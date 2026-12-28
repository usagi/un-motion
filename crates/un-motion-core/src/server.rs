use actix_cors::Cors;
use actix_web::{
	App, Error, HttpResponse, HttpServer, Responder, get,
	http::header,
	post, put,
	web::{self, Bytes},
};
use futures_util::{StreamExt, stream};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::Duration;

use crate::{ActiveProfileRequest, CoreApiConfig, CoreControlState, CoreEvent, CoreProfileDocument, CoreSnapshot, RuntimeStatus};

const TELEMETRY_STREAM_INTERVAL_MS: u64 = 250;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StatusResponse {
	pub status: RuntimeStatus,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotResponse {
	pub snapshot: CoreSnapshot,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProfileDocumentResponse {
	pub selection: CoreProfileDocument,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProfileDocumentRequest {
	pub selection: CoreProfileDocument,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileDocumentSyncRequest {
	pub selection: CoreProfileDocument,
	#[serde(default)]
	pub expected_profile_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct NeutralCalibrationRequest {
	#[serde(default = "default_neutral_calibration_sample_count")]
	pub valid_sample_count: usize,
	#[serde(default)]
	pub pose: Option<String>,
}

fn default_neutral_calibration_sample_count() -> usize {
	45
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FacePoseModelBuildRequest {
	#[serde(default = "default_face_pose_model_sample_count")]
	pub valid_sample_count: usize,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FaceRangeStepRequest {
	pub step: String,
	/// この顔を探し始める。
	#[serde(default)]
	pub begin: bool,
}

fn yes() -> bool {
	true
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RecordingRequest {
	pub name: String,
	/// 送る通りの動きを録る。書かなければ、そうする。
	#[serde(default = "yes")]
	pub as_sent: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AnalysisExtrasCaptureRequest {
	pub output_dir: PathBuf,
	#[serde(default = "default_analysis_extras_duration_ms")]
	pub duration_ms: u64,
}

fn default_analysis_extras_duration_ms() -> u64 {
	1000
}

fn default_face_pose_model_sample_count() -> usize {
	90
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HealthResponse {
	pub ok: bool,
}

pub fn configure_api(cfg: &mut web::ServiceConfig) {
	cfg.service(healthz)
		.service(exit_core)
		.service(get_status)
		.service(start_runtime)
		.service(stop_runtime)
		.service(calibrate_neutral)
		.service(clear_neutral_calibration)
		.service(build_face_pose_model)
		.service(measure_face_step)
		.service(finish_face_range)
		.service(begin_recording)
		.service(end_recording)
		.service(capture_unmotion_pose)
		.service(read_figure)
		.service(profiles)
		.service(profile_document)
		.service(set_profile_document)
		.service(sync_profile_document)
		.service(active_profile)
		.service(set_active_profile)
		.service(runtime_snapshot)
		.service(telemetry_stream)
		.service(events)
		.service(events_stream);
	// 入力画像をファイルに書く。開発用の構成だけに置き、配布版には入れない。
	if cfg!(feature = "diagnostic-images") {
		cfg.service(capture_analysis_extras);
	}
}

fn core_api_cors() -> Cors {
	Cors::default()
		.allowed_origin_fn(|origin, _req_head| is_allowed_core_api_origin(origin))
		.allowed_methods(["GET", "POST", "PUT", "OPTIONS"])
		.allowed_headers([header::CONTENT_TYPE])
		.max_age(3600)
		// 開いているウェブサイトから、読めないまでも操作だけ送り込まれるのを断る。
		.block_on_origin_mismatch(true)
}

fn is_allowed_core_api_origin(origin: &header::HeaderValue) -> bool {
	let Ok(origin) = origin.to_str() else {
		return false;
	};

	is_loopback_http_origin(origin)
}

fn is_loopback_http_origin(origin: &str) -> bool {
	let Some(authority) = origin
		.strip_prefix("http://")
		.or_else(|| origin.strip_prefix("https://"))
		.and_then(|origin| origin.split(['/', '?', '#']).next())
	else {
		return false;
	};

	let host = if authority.starts_with('[') {
		let Some(end) = authority.find(']') else {
			return false;
		};
		&authority[..=end]
	} else {
		authority.split(':').next().unwrap_or(authority)
	};

	matches!(host, "localhost" | "127.0.0.1" | "[::1]")
}

pub async fn run_api_server(config: CoreApiConfig, state: CoreControlState) -> std::io::Result<()> {
	config.validate().map_err(std::io::Error::other)?;
	let bind_addr = config.bind_addr;
	let auto_start_runtime = config.auto_start_runtime;
	let api_worker_threads = config.normalized_api_worker_threads();
	let state_for_auto_start = state.clone();
	let config_data = web::Data::new(config);
	let state_data = web::Data::new(state);
	// 口を取れてから動かし始める。ふさがっていれば、カメラに触れる前に終わる。
	let server = HttpServer::new(move || {
		App::new()
			.wrap(core_api_cors())
			.app_data(config_data.clone())
			.app_data(state_data.clone())
			.configure(configure_api)
	})
	.workers(api_worker_threads)
	.bind(bind_addr)?;
	for addr in server.addrs() {
		println!("listening on {addr}");
	}
	if auto_start_runtime {
		// `selected_profile_id` の現在値で runtime を起動。失敗しても API server は
		// 上げてアプリの窓からエラーを観測できるようにする (Capturer 終了は避ける)。
		let status = state_for_auto_start.start_runtime().await;
		if !status.running {
			tracing::warn!(
				target: "un_motion_core::server",
				health = %status.health,
				"auto_start_runtime requested but runtime did not start (continuing to serve API)",
			);
		} else {
			tracing::info!(
				target: "un_motion_core::server",
				active_profile_id = %status.active_profile_id,
				"auto_start_runtime succeeded",
			);
		}
	}
	server.run().await
}

#[get("/healthz")]
async fn healthz() -> impl Responder {
	web::Json(HealthResponse { ok: true })
}

#[post("/api/core/exit")]
async fn exit_core(state: web::Data<CoreControlState>) -> impl Responder {
	actix_web::rt::spawn(async move {
		tokio::time::sleep(Duration::from_millis(100)).await;
		stop_before_exit(&state).await;
		std::process::exit(0);
	});
	web::Json(HealthResponse { ok: true })
}

/// カメラの設定を元へ戻し、録画を書き終える。窓は7秒で見切るので、その前に諦める。
pub(crate) async fn stop_before_exit(state: &CoreControlState) {
	if tokio::time::timeout(Duration::from_secs(6), state.stop_runtime()).await.is_err() {
		tracing::warn!("the runtime did not stop in time; exiting anyway");
	}
}

#[get("/api/status")]
async fn get_status(state: web::Data<CoreControlState>) -> impl Responder {
	web::Json(StatusResponse {
		status: state.status().await,
	})
}

#[post("/api/runtime/start")]
async fn start_runtime(state: web::Data<CoreControlState>) -> impl Responder {
	web::Json(StatusResponse {
		status: state.start_runtime().await,
	})
}

#[post("/api/runtime/stop")]
async fn stop_runtime(state: web::Data<CoreControlState>) -> impl Responder {
	web::Json(StatusResponse {
		status: state.stop_runtime().await,
	})
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CalibrationTargetQuery {
	expected_profile_id: Option<String>,
}

#[post("/api/runtime/calibration/neutral")]
async fn calibrate_neutral(
	state: web::Data<CoreControlState>,
	request: web::Json<NeutralCalibrationRequest>,
	target: web::Query<CalibrationTargetQuery>,
) -> HttpResponse {
	match state
		.calibrate_neutral_for_profile(
			request.valid_sample_count,
			request.pose.as_deref(),
			target.expected_profile_id.as_deref(),
		)
		.await
	{
		Ok(selection) => HttpResponse::Ok().json(ProfileDocumentResponse { selection }),
		Err(error) => HttpResponse::BadRequest().body(error.to_string()),
	}
}

#[post("/api/runtime/calibration/neutral/clear")]
async fn clear_neutral_calibration(state: web::Data<CoreControlState>, target: web::Query<CalibrationTargetQuery>) -> HttpResponse {
	match state
		.clear_neutral_calibration_for_profile(target.expected_profile_id.as_deref())
		.await
	{
		Ok(selection) => HttpResponse::Ok().json(ProfileDocumentResponse { selection }),
		Err(error) => HttpResponse::BadRequest().body(error.to_string()),
	}
}

#[post("/api/runtime/face-pose-model/build")]
async fn build_face_pose_model(
	state: web::Data<CoreControlState>,
	request: web::Json<FacePoseModelBuildRequest>,
	target: web::Query<CalibrationTargetQuery>,
) -> HttpResponse {
	match state
		.build_face_pose_model_for_profile(request.valid_sample_count, target.expected_profile_id.as_deref())
		.await
	{
		Ok(selection) => HttpResponse::Ok().json(ProfileDocumentResponse { selection }),
		Err(error) => HttpResponse::BadRequest().body(error.to_string()),
	}
}

#[post("/api/runtime/face-range/step")]
async fn measure_face_step(
	state: web::Data<CoreControlState>,
	request: web::Json<FaceRangeStepRequest>,
	target: web::Query<CalibrationTargetQuery>,
) -> HttpResponse {
	match state
		.measure_face_step(&request.step, request.begin, target.expected_profile_id.as_deref())
		.await
	{
		Ok(held) => HttpResponse::Ok().json(serde_json::json!({ "held": held })),
		Err(error) => HttpResponse::BadRequest().body(error.to_string()),
	}
}

#[post("/api/runtime/face-range/finish")]
async fn finish_face_range(state: web::Data<CoreControlState>, target: web::Query<CalibrationTargetQuery>) -> HttpResponse {
	match state.finish_face_range(target.expected_profile_id.as_deref()).await {
		Ok(selection) => HttpResponse::Ok().json(ProfileDocumentResponse { selection }),
		Err(error) => HttpResponse::BadRequest().body(error.to_string()),
	}
}

#[post("/api/runtime/recording/begin")]
async fn begin_recording(
	state: web::Data<CoreControlState>,
	request: web::Json<RecordingRequest>,
	target: web::Query<CalibrationTargetQuery>,
) -> HttpResponse {
	let begun = state.begin_recording(&request.name, request.as_sent, target.expected_profile_id.as_deref());
	match begun.await {
		Ok(path) => HttpResponse::Ok().json(serde_json::json!({ "path": path })),
		Err(error) => HttpResponse::BadRequest().body(format!("{error:#}")),
	}
}

#[post("/api/runtime/recording/end")]
async fn end_recording(state: web::Data<CoreControlState>, target: web::Query<CalibrationTargetQuery>) -> HttpResponse {
	match state.end_recording(target.expected_profile_id.as_deref()).await {
		Ok(path) => HttpResponse::Ok().json(serde_json::json!({ "path": path })),
		Err(error) => HttpResponse::BadRequest().body(format!("{error:#}")),
	}
}

#[get("/api/runtime/unmf/pose")]
async fn capture_unmotion_pose(state: web::Data<CoreControlState>) -> HttpResponse {
	match state.capture_unmotion_frame().await {
		Ok(frame) => HttpResponse::Ok().json(frame),
		Err(error) => HttpResponse::BadRequest().body(error.to_string()),
	}
}

#[get("/api/runtime/figure")]
async fn read_figure(state: web::Data<CoreControlState>) -> HttpResponse {
	match state.read_figure().await {
		Ok(Some(figure)) => HttpResponse::Ok().json(figure),
		Ok(None) => HttpResponse::NoContent().finish(),
		Err(error) => HttpResponse::BadRequest().body(error.to_string()),
	}
}

#[post("/api/runtime/analysis-extras")]
async fn capture_analysis_extras(state: web::Data<CoreControlState>, request: web::Json<AnalysisExtrasCaptureRequest>) -> HttpResponse {
	match state.capture_analysis_extras(request.output_dir.clone(), request.duration_ms).await {
		Ok(samples) => HttpResponse::Ok().json(serde_json::json!({
			"schema": "un-motion.dev.analysis-extras.v1",
			"durationMs": request.duration_ms,
			"outputDir": request.output_dir,
			"samples": samples,
		})),
		Err(error) => HttpResponse::BadRequest().body(error.to_string()),
	}
}

#[get("/api/profiles")]
async fn profiles(state: web::Data<CoreControlState>) -> impl Responder {
	web::Json(SnapshotResponse {
		snapshot: state.snapshot().await,
	})
}

#[get("/api/profiles/document")]
async fn profile_document(state: web::Data<CoreControlState>) -> impl Responder {
	web::Json(ProfileDocumentResponse {
		selection: state.profile_document().await,
	})
}

#[put("/api/profiles/document")]
async fn set_profile_document(state: web::Data<CoreControlState>, request: web::Json<ProfileDocumentRequest>) -> HttpResponse {
	match state.set_profile_document(request.selection.clone()).await {
		Ok(selection) => HttpResponse::Ok().json(ProfileDocumentResponse { selection }),
		Err(error) => HttpResponse::InternalServerError().body(error.to_string()),
	}
}

#[put("/api/profiles/document/sync")]
async fn sync_profile_document(state: web::Data<CoreControlState>, request: web::Json<ProfileDocumentSyncRequest>) -> HttpResponse {
	match state
		.sync_profile_document_for_target(request.selection.clone(), request.expected_profile_id.as_deref())
		.await
	{
		Ok(selection) => HttpResponse::Ok().json(ProfileDocumentResponse { selection }),
		Err(error) if error.is::<crate::control::ProfileSyncTargetMissing>() => HttpResponse::Conflict().body(error.to_string()),
		Err(error) if error.is::<crate::control::ProfileSyncTargetChanged>() => HttpResponse::Conflict().body(error.to_string()),
		Err(error) => HttpResponse::InternalServerError().body(error.to_string()),
	}
}

#[get("/api/profiles/active")]
async fn active_profile(state: web::Data<CoreControlState>) -> impl Responder {
	web::Json(StatusResponse {
		status: state.status().await,
	})
}

#[put("/api/profiles/active")]
async fn set_active_profile(state: web::Data<CoreControlState>, request: web::Json<ActiveProfileRequest>) -> HttpResponse {
	match state.set_active_profile(&request.profile_id).await {
		Ok(status) => HttpResponse::Ok().json(StatusResponse { status }),
		Err(error) => HttpResponse::NotFound().body(error.to_string()),
	}
}

#[get("/api/runtime/snapshot")]
async fn runtime_snapshot(state: web::Data<CoreControlState>) -> impl Responder {
	web::Json(SnapshotResponse {
		snapshot: state.snapshot().await,
	})
}

#[get("/api/telemetry/stream")]
async fn telemetry_stream(state: web::Data<CoreControlState>) -> HttpResponse {
	let samples = stream::unfold(
		(
			state.clone(),
			tokio::time::interval(Duration::from_millis(TELEMETRY_STREAM_INTERVAL_MS)),
		),
		|(state, mut interval)| async move {
			interval.tick().await;
			let snapshot = state.snapshot().await;
			Some((Ok::<Bytes, Error>(format_sse_json("telemetry", None, &snapshot)), (state, interval)))
		},
	);

	sse_response(samples)
}

#[get("/api/events")]
async fn events(state: web::Data<CoreControlState>) -> HttpResponse {
	events_response(state).await
}

#[get("/api/events/stream")]
async fn events_stream(state: web::Data<CoreControlState>) -> HttpResponse {
	events_response(state).await
}

async fn events_response(state: web::Data<CoreControlState>) -> HttpResponse {
	let (initial_event, receiver) = subscribe_before_snapshot(&state).await;
	let initial = stream::once(async move { Ok::<Bytes, Error>(format_sse_event(&initial_event)) });
	let event_stream = stream::unfold((state.clone(), receiver), |(state, receiver)| async move {
		let (event, next_receiver) = receive_event_or_resync(&state, receiver).await?;
		Some((Ok::<Bytes, Error>(format_sse_event(&event)), (state, next_receiver)))
	});

	sse_response(initial.chain(event_stream))
}

async fn receive_event_or_resync(
	state: &CoreControlState,
	mut receiver: tokio::sync::broadcast::Receiver<CoreEvent>,
) -> Option<(CoreEvent, tokio::sync::broadcast::Receiver<CoreEvent>)> {
	match classify_event_delivery(receiver.recv().await) {
		EventDelivery::Event(event) => Some((*event, receiver)),
		EventDelivery::Snapshot => Some(subscribe_before_snapshot(state).await),
		EventDelivery::Closed => None,
	}
}

async fn subscribe_before_snapshot(state: &CoreControlState) -> (CoreEvent, tokio::sync::broadcast::Receiver<CoreEvent>) {
	let receiver = state.subscribe();
	let snapshot = state.snapshot_event().await;
	(snapshot, receiver)
}

enum EventDelivery {
	Event(Box<CoreEvent>),
	Snapshot,
	Closed,
}

fn classify_event_delivery(result: Result<CoreEvent, tokio::sync::broadcast::error::RecvError>) -> EventDelivery {
	match result {
		Ok(event) => EventDelivery::Event(Box::new(event)),
		Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => EventDelivery::Snapshot,
		Err(tokio::sync::broadcast::error::RecvError::Closed) => EventDelivery::Closed,
	}
}

fn sse_response<S>(body: S) -> HttpResponse
where
	S: futures_util::Stream<Item = Result<Bytes, Error>> + 'static,
{
	HttpResponse::Ok()
		.insert_header(("content-type", "text/event-stream"))
		.insert_header(("cache-control", "no-cache"))
		.streaming(body)
}

fn format_sse_event(event: &CoreEvent) -> Bytes {
	format_sse_json(event.kind.sse_name(), Some(event.sequence), event)
}

fn format_sse_json<T: Serialize>(event_name: &str, id: Option<u64>, payload: &T) -> Bytes {
	let payload = serde_json::to_string(payload).unwrap_or_else(|_| "{}".to_string());
	let id = id.map(|id| format!("id: {id}\n")).unwrap_or_default();
	Bytes::from(format!("{id}event: {event_name}\ndata: {payload}\n\n"))
}

#[cfg(test)]
mod tests {
	use actix_web::{
		App,
		http::{StatusCode, header},
		test, web,
	};

	use super::*;

	#[actix_web::test]
	async fn lagged_event_delivery_requests_a_snapshot() {
		assert!(matches!(
			classify_event_delivery(Err(tokio::sync::broadcast::error::RecvError::Lagged(7))),
			EventDelivery::Snapshot
		));
	}

	#[actix_web::test]
	async fn event_subscription_is_active_after_initial_snapshot() {
		let state = CoreControlState::default();
		let (_, mut receiver) = subscribe_before_snapshot(&state).await;

		state.start_runtime().await;
		let event = receiver.recv().await.expect("runtime event");
		assert_eq!(event.kind, crate::CoreEventKind::RuntimeStarted);
		state.stop_runtime().await;
	}

	#[actix_web::test]
	async fn lagged_event_subscription_discards_pre_snapshot_queue() {
		let state = CoreControlState::default();
		let receiver = state.subscribe();
		for index in 0..130 {
			let mut document = state.profile_document().await;
			document.profiles[0].name = format!("profile-{index}");
			state.set_profile_document(document).await.expect("profile update");
		}

		let (event, mut receiver) = receive_event_or_resync(&state, receiver).await.expect("resync event");
		assert_eq!(event.kind, crate::CoreEventKind::Snapshot);
		assert!(matches!(
			receiver.try_recv(),
			Err(tokio::sync::broadcast::error::TryRecvError::Empty)
		));
	}

	#[actix_web::test]
	async fn a_web_site_cannot_operate_the_capturer() {
		let app = test::init_service(
			App::new()
				.wrap(core_api_cors())
				.app_data(web::Data::new(CoreControlState::default()))
				.configure(configure_api),
		)
		.await;
		for (origin, ok) in [
			(None, true),
			(Some("http://127.0.0.1:5173"), true),
			(Some("https://example.com"), false),
		] {
			let mut request = test::TestRequest::post().uri("/api/runtime/stop");
			if let Some(origin) = origin {
				request = request.insert_header((header::ORIGIN, origin));
			}
			let reply = test::try_call_service(&app, request.to_request()).await;
			assert_eq!(reply.is_ok_and(|r| r.status().is_success()), ok, "{origin:?}");
		}
	}

	#[actix_web::test]
	async fn rest_start_stop_status_endpoints_work() {
		let app = test::init_service(
			App::new()
				.app_data(web::Data::new(CoreControlState::default()))
				.configure(configure_api),
		)
		.await;

		let status: StatusResponse = test::call_and_read_body_json(&app, test::TestRequest::get().uri("/api/status").to_request()).await;
		assert!(!status.status.running);

		let started: StatusResponse =
			test::call_and_read_body_json(&app, test::TestRequest::post().uri("/api/runtime/start").to_request()).await;
		assert!(started.status.running);

		let stopped: StatusResponse =
			test::call_and_read_body_json(&app, test::TestRequest::post().uri("/api/runtime/stop").to_request()).await;
		assert!(!stopped.status.running);
	}

	#[actix_web::test]
	async fn calibration_endpoints_enforce_expected_target() {
		let state = CoreControlState::default();
		let before = state.profile_document().await;
		let app = test::init_service(App::new().app_data(web::Data::new(state.clone())).configure(configure_api)).await;
		for path in [
			"/api/runtime/calibration/neutral",
			"/api/runtime/calibration/neutral/clear",
			"/api/runtime/face-pose-model/build",
			"/api/runtime/face-range/finish",
			"/api/runtime/recording/end",
		] {
			let uri = format!("{path}?expectedProfileId=not-the-active-profile");
			let response = test::call_service(
				&app,
				test::TestRequest::post().uri(&uri).set_json(serde_json::json!({})).to_request(),
			)
			.await;
			assert_eq!(response.status(), StatusCode::BAD_REQUEST);
			let body = test::read_body(response).await;
			assert!(std::str::from_utf8(&body).unwrap().contains("calibration_target_conflict"));
			assert_eq!(state.profile_document().await, before);
		}
		assert!(!state.status().await.running);
	}

	#[actix_web::test]
	async fn cors_allows_loopback_dev_origin() {
		let app = test::init_service(
			App::new()
				.wrap(core_api_cors())
				.app_data(web::Data::new(CoreControlState::default()))
				.configure(configure_api),
		)
		.await;

		let response = test::call_service(
			&app,
			test::TestRequest::get()
				.uri("/api/status")
				.insert_header((header::ORIGIN, "http://localhost:1420"))
				.to_request(),
		)
		.await;

		assert_eq!(response.status(), StatusCode::OK);
		assert_eq!(
			response
				.headers()
				.get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
				.and_then(|value| value.to_str().ok()),
			Some("http://localhost:1420")
		);
	}

	#[actix_web::test]
	async fn cors_rejects_non_local_browser_origin() {
		let app = test::init_service(
			App::new()
				.wrap(core_api_cors())
				.app_data(web::Data::new(CoreControlState::default()))
				.configure(configure_api),
		)
		.await;

		let response = test::call_service(
			&app,
			test::TestRequest::get()
				.uri("/api/status")
				.insert_header((header::ORIGIN, "https://example.com"))
				.to_request(),
		)
		.await;

		assert!(!response.status().is_success());
		assert!(response.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN).is_none());
	}

	#[actix_web::test]
	async fn active_profile_endpoint_rejects_unknown_profile() {
		let app = test::init_service(
			App::new()
				.app_data(web::Data::new(CoreControlState::default()))
				.configure(configure_api),
		)
		.await;
		let response = test::call_service(
			&app,
			test::TestRequest::put()
				.uri("/api/profiles/active")
				.set_json(ActiveProfileRequest {
					profile_id: "missing".to_string(),
				})
				.to_request(),
		)
		.await;
		assert_eq!(response.status(), StatusCode::NOT_FOUND);
	}

	#[actix_web::test]
	async fn profile_document_endpoint_roundtrips_selection() {
		let app = test::init_service(
			App::new()
				.app_data(web::Data::new(CoreControlState::default()))
				.configure(configure_api),
		)
		.await;
		let initial: ProfileDocumentResponse =
			test::call_and_read_body_json(&app, test::TestRequest::get().uri("/api/profiles/document").to_request()).await;
		assert_eq!(initial.selection.selected_profile_id, "default");

		let mut selection = initial.selection;
		selection.profiles[0].name = "Renamed".to_string();
		let updated: ProfileDocumentResponse = test::call_and_read_body_json(
			&app,
			test::TestRequest::put()
				.uri("/api/profiles/document")
				.set_json(ProfileDocumentRequest { selection })
				.to_request(),
		)
		.await;

		assert_eq!(updated.selection.profiles[0].name, "Renamed");
	}

	#[actix_web::test]
	async fn profile_document_sync_endpoint_rejects_changed_target() {
		let state = CoreControlState::default();
		let before = state.profile_document().await;
		let target = before.selected_profile_id.clone();
		let mut incoming = before.clone();
		incoming.profiles.iter_mut().find(|profile| profile.id == target).unwrap().name = "reviewed edit".into();
		let app = test::init_service(App::new().app_data(web::Data::new(state.clone())).configure(configure_api)).await;
		let response = test::call_service(
			&app,
			test::TestRequest::put()
				.uri("/api/profiles/document/sync")
				.set_json(serde_json::json!({"selection": incoming, "expectedProfileId": "previous-target"}))
				.to_request(),
		)
		.await;
		assert_eq!(response.status(), actix_web::http::StatusCode::CONFLICT);
		assert_eq!(state.profile_document().await, before);
		assert_eq!(state.status().await.active_profile_id, target);
		assert!(!state.status().await.running);
		let response = test::call_service(
			&app,
			test::TestRequest::put()
				.uri("/api/profiles/document/sync")
				.set_json(serde_json::json!({"selection": incoming, "expectedProfileId": target}))
				.to_request(),
		)
		.await;
		assert_eq!(response.status(), actix_web::http::StatusCode::OK);
		assert_eq!(state.profile_document().await, incoming);
	}

	#[actix_web::test]
	async fn profile_document_sync_endpoint_preserves_active_selection() {
		let state = CoreControlState::new(vec![
			crate::CoreProfile {
				id: "p1".to_string(),
				name: "p1".to_string(),
				note: String::new(),
				icon_path: None,
				group: String::new(),
				engine: None,
			},
			crate::CoreProfile {
				id: "p2".to_string(),
				name: "p2".to_string(),
				note: String::new(),
				icon_path: None,
				group: String::new(),
				engine: None,
			},
		]);
		let app = test::init_service(App::new().app_data(web::Data::new(state)).configure(configure_api)).await;
		let mut initial: ProfileDocumentResponse =
			test::call_and_read_body_json(&app, test::TestRequest::get().uri("/api/profiles/document").to_request()).await;
		assert_eq!(initial.selection.selected_profile_id, "p1");

		initial.selection.selected_profile_id = "p2".to_string();
		initial.selection.profiles[1].name = "Changed p2".to_string();
		let updated: ProfileDocumentResponse = test::call_and_read_body_json(
			&app,
			test::TestRequest::put()
				.uri("/api/profiles/document/sync")
				.set_json(ProfileDocumentRequest {
					selection: initial.selection,
				})
				.to_request(),
		)
		.await;

		assert_eq!(updated.selection.selected_profile_id, "p1");
		assert_eq!(updated.selection.profiles[1].name, "Changed p2");

		let before = updated.selection.clone();
		let mut missing_active = updated.selection;
		missing_active.profiles.retain(|profile| profile.id == "p2");
		missing_active.selected_profile_id = "p2".into();
		let response = test::call_service(
			&app,
			test::TestRequest::put()
				.uri("/api/profiles/document/sync")
				.set_json(ProfileDocumentRequest { selection: missing_active })
				.to_request(),
		)
		.await;
		assert_eq!(response.status(), actix_web::http::StatusCode::CONFLICT);
		let unchanged: ProfileDocumentResponse =
			test::call_and_read_body_json(&app, test::TestRequest::get().uri("/api/profiles/document").to_request()).await;
		assert_eq!(unchanged.selection, before);
	}

	#[actix_web::test]
	async fn sse_event_format_contains_event_name_and_json_payload() {
		let state = CoreControlState::default();
		let event = state.snapshot_event().await;
		let formatted = String::from_utf8(format_sse_event(&event).to_vec()).expect("utf8");
		assert!(formatted.contains("event: snapshot"));
		assert!(formatted.contains("\"activeProfileId\":\"default\""));
	}

	#[actix_web::test]
	async fn runtime_snapshot_endpoint_returns_snapshot() {
		let app = test::init_service(
			App::new()
				.app_data(web::Data::new(CoreControlState::default()))
				.configure(configure_api),
		)
		.await;

		let response: SnapshotResponse =
			test::call_and_read_body_json(&app, test::TestRequest::get().uri("/api/runtime/snapshot").to_request()).await;

		assert_eq!(response.snapshot.status.active_profile_id, "default");
	}

	#[actix_web::test]
	async fn telemetry_stream_endpoint_is_sampled_sse() {
		let app = test::init_service(
			App::new()
				.app_data(web::Data::new(CoreControlState::default()))
				.configure(configure_api),
		)
		.await;

		let response = test::call_service(&app, test::TestRequest::get().uri("/api/telemetry/stream").to_request()).await;

		assert_eq!(response.status(), StatusCode::OK);
		assert_eq!(
			response.headers().get("content-type").and_then(|value| value.to_str().ok()),
			Some("text/event-stream")
		);
	}

	#[actix_web::test]
	async fn telemetry_sse_payload_contains_snapshot_without_event_sequence() {
		let state = CoreControlState::default();
		let formatted = String::from_utf8(format_sse_json("telemetry", None, &state.snapshot().await).to_vec()).expect("utf8");

		assert!(!formatted.contains("id: "));
		assert!(formatted.contains("event: telemetry"));
		assert!(formatted.contains("\"activeProfileId\":\"default\""));
	}
}
