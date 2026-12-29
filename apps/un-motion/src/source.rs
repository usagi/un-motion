//! 動きの元1つ分の設定。書きかけと保存済みを別に持ち、保存する時はその1件だけを書き換える。

use crate::sky::Uses;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json, json};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use un_motion_profile_schema::{
	CoreProfileDocument, CoreProfileDocumentProfile as Profile, CoreProfileDocumentSource, CoreProfileDocumentStore,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Engine {
	Camera,
	Phone,
	App,
	Mic,
	File,
}

pub struct Source {
	pub id: String,
	/// 最後に読んだ、または保存した中身。まだ一度も保存していなければ `None`。
	saved: Option<Profile>,
	draft: Json,
	/// 何もない時に置いた見本の、置いた時の中身。
	sample: Option<Json>,
}

pub enum SaveError {
	/// 開いた後に、ほかで変えられている。
	Changed,
	Io(String),
}

pub const RUN: &str = "runtimeSelection";
pub const PIPE: &str = "pipelineComponents";
pub const MOD: &str = "modifier";
pub const CLIP_START: [&str; 2] = [PIPE, "inputStartSeconds"];
pub const CLIP_END: [&str; 2] = [PIPE, "inputEndSeconds"];
pub const CLIP_REPEAT: [&str; 2] = [PIPE, "inputRepeat"];

/// 測って得た物。書きかけの変更があっても、ファイルの側を正とする。
pub const MEASURED: [&str; 5] = [
	"neutralCalibrationEnabled",
	"neutralCalibrationRotations",
	"neutralCalibrationPose",
	"facePoseModel",
	"faceRange",
];

impl Source {
	pub fn from_saved(profile: Profile) -> Self {
		let draft = serde_json::to_value(&profile).expect("a profile is plain data");
		Self {
			id: profile.id.clone(),
			saved: Some(profile),
			draft,
			sample: None,
		}
	}

	pub fn create(id: String, name: &str) -> Self {
		let draft = json!({
			"id": id,
			"name": name,
			(RUN): {
				"engine": "mediapipe-native",
				"zenohEnabled": true,
				"vmcEnabled": false,
				"vrcOscEnabled": false,
				(MOD): {
					"headEnabled": true, "faceEnabled": true, "handsEnabled": true, "armsIkEnabled": true, "torsoEnabled": true, "legsEnabled": false, "feetEnabled": false,
					"smoothingEmaEnabled": false, "smoothingOneEuroEnabled": true, "smoothingConfidenceAdaptiveCutoff": true, "adaptiveMinCutoffHz": 1.0, "adaptiveBeta": 0.12,
				},
			},
		});
		Self {
			id,
			saved: None,
			draft,
			sample: None,
		}
	}

	/// 何もない時に置く見本。手を加えるまでは、失って困る変更と見なさない。
	pub fn sample(name: &str) -> Self {
		let mut new = Self::create("default".into(), name);
		new.sample = Some(new.draft.clone());
		new
	}

	/// 閉じると失われる変更があるか。
	pub fn unsaved(&self) -> bool {
		self.dirty() && !(self.is_new() && self.sample.as_ref() == Some(&self.draft))
	}

	pub fn duplicate(&self, id: String, name: &str) -> Self {
		let mut copy = Self {
			id: id.clone(),
			saved: None,
			draft: self.draft.clone(),
			sample: None,
		};
		copy.set(&["id"], id);
		copy.set(&["name"], name);
		copy.set(&["createdAt"], "");
		copy
	}

	pub fn profile(&self) -> Result<Profile, String> {
		serde_json::from_value(self.draft.clone()).map_err(|e| e.to_string())
	}

	/// 動きに関わる設定。名前やメモは含まない。書きかけが読めない形なら `None`。
	pub fn motion(&self) -> Option<Json> {
		Self::motion_of(&self.profile().ok()?)
	}

	/// `motion` と同じ物の、保存してある方。本体は始まる時にこちらを読む。
	pub fn saved_motion(&self) -> Option<Json> {
		Self::motion_of(self.saved.as_ref()?)
	}

	fn motion_of(profile: &Profile) -> Option<Json> {
		let p = serde_json::to_value(profile).ok()?;
		Some(json!([p.get(RUN), p.get(PIPE)]))
	}

	/// 別の PC にも送るか。
	pub fn sends_far(&self) -> bool {
		self.targets()[0] && self.flag(&[RUN, "zenohLanEnabled"]).unwrap_or(false)
	}

	pub fn is_new(&self) -> bool {
		self.saved.is_none()
	}

	pub fn dirty(&self) -> bool {
		self.saved.is_none() || self.saved != self.profile().ok()
	}

	pub fn revert(&mut self) {
		if let Some(saved) = &self.saved {
			self.draft = serde_json::to_value(saved).expect("a profile is plain data");
		}
	}

	/// ファイルの側が変わった時に、書きかけを残したまま合わせ直す。
	pub fn rebase(&mut self, disk: Profile) {
		if !self.dirty() {
			*self = Self::from_saved(disk);
			return;
		}
		let fresh = Self::from_saved(disk);
		for key in MEASURED {
			match fresh.get(&[RUN, MOD, key]) {
				Some(value) => self.set(&[RUN, MOD, key], value.clone()),
				None => self.remove(&[RUN, MOD, key]),
			}
		}
		self.saved = fresh.saved;
	}

	pub fn get(&self, path: &[&str]) -> Option<&Json> {
		path.iter().try_fold(&self.draft, |at, key| at.get(key)).filter(|v| !v.is_null())
	}

	pub fn text(&self, path: &[&str]) -> &str {
		self.get(path).and_then(Json::as_str).unwrap_or_default()
	}

	pub fn flag(&self, path: &[&str]) -> Option<bool> {
		self.get(path)?.as_bool()
	}

	pub fn number(&self, path: &[&str]) -> Option<f64> {
		self.get(path)?.as_f64()
	}

	pub fn set(&mut self, path: &[&str], value: impl Into<Json>) {
		let (last, parents) = path.split_last().expect("a path has a name");
		let mut at = &mut self.draft;
		for key in parents {
			at = object(at).entry(*key).or_insert(Json::Null);
		}
		object(at).insert((*last).to_string(), value.into());
	}

	pub fn remove(&mut self, path: &[&str]) {
		if self.get(path).is_some() {
			self.set(path, Json::Null);
		}
	}

	pub fn name(&self) -> String {
		self.text(&["name"]).to_string()
	}

	pub fn engine(&self) -> Engine {
		match self.text(&[RUN, "engine"]) {
			"ifacialmocap" => Engine::Phone,
			"vmc" => Engine::App,
			"microphone" => Engine::Mic,
			_ if self.text(&[PIPE, "input"]).starts_with("file-") => Engine::File,
			_ => Engine::Camera,
		}
	}

	// VMC can carry full-body data. Keep hidden body preferences intact for iFacialMocap.
	fn body_switches(&self) -> &'static [&'static str] {
		match self.engine() {
			Engine::App => &["armsIkEnabled", "handsEnabled", "torsoEnabled", "legsEnabled", "feetEnabled"],
			_ => &[],
		}
	}

	pub fn expression_only(&self) -> bool {
		let parts = self.uses();
		parts.face && !parts.head && self.body_switches().iter().all(|key| self.flag(&[RUN, MOD, key]) == Some(false))
	}

	pub fn select_expression_only(&mut self) {
		if matches!(self.engine(), Engine::App | Engine::Phone) {
			self.set(&[RUN, MOD, "headEnabled"], false);
			self.set(&[RUN, MOD, "faceEnabled"], true);
			for key in self.body_switches() {
				self.set(&[RUN, MOD, key], false);
			}
		}
	}

	pub fn set_engine(&mut self, engine: Engine) {
		if engine == self.engine() {
			return;
		}
		let id = match engine {
			Engine::Camera | Engine::File => "mediapipe-native",
			Engine::Phone => "ifacialmocap",
			Engine::App => "vmc",
			Engine::Mic => "microphone",
		};
		self.set(&[RUN, "engine"], id);
		self.remove(&[PIPE, "engine"]);
		self.remove(&[PIPE, "input"]);
		if engine == Engine::File {
			let path = self.text(&[PIPE, "inputPath"]).to_string();
			self.set_file(&path);
		}
	}

	pub fn set_file(&mut self, path: &str) {
		let kind = Path::new(path)
			.extension()
			.and_then(|e| e.to_str())
			.unwrap_or_default()
			.to_ascii_lowercase();
		let input = match kind.as_str() {
			"png" | "jpg" | "jpeg" => "file-image",
			_ if un_motion_record::clip::is_motion(Path::new(path)) => "file-motion",
			_ => "file-video",
		};
		if self.text(&[PIPE, "inputPath"]) != path {
			self.remove(&CLIP_START);
			self.remove(&CLIP_END);
		}
		self.set(&[PIPE, "input"], input);
		self.set(&[PIPE, "inputPath"], path);
		if input != "file-motion" || self.flag(&CLIP_REPEAT).is_none() {
			self.set(&CLIP_REPEAT, true);
		}
	}

	/// 出来上がった動きを流すので、合わせ方を重ねない。声の口も、録った時の物を使う。
	pub fn play_as_is(&mut self) {
		self.remove(&[RUN, MOD]);
		self.set(&[RUN, "microphoneEnabled"], false);
	}

	/// 送った通りの動きを流す入力か。
	pub fn plays_as_sent(&self) -> bool {
		self.recorded() && un_motion_record::clip::is_as_sent(Path::new(self.text(&[PIPE, "inputPath"]))).unwrap_or(false)
	}

	/// 録った動きを流す入力か。カメラの絵を読まないので、認識の設定は効かない。
	pub fn recorded(&self) -> bool {
		self.engine() == Engine::File && self.text(&[PIPE, "input"]) == "file-motion"
	}

	/// 絵から動きを読み取る入力か。
	pub fn sees(&self) -> bool {
		matches!(self.engine(), Engine::Camera | Engine::File) && !self.recorded()
	}

	pub fn uses(&self) -> Uses {
		let on = |key| self.flag(&[RUN, MOD, key]).unwrap_or(true);
		match self.engine() {
			Engine::Mic => Uses {
				mouth: true,
				..Uses::default()
			},
			Engine::Phone => Uses {
				head: on("headEnabled"),
				face: on("faceEnabled"),
				mouth: self.voice(),
				..Uses::default()
			},
			_ => Uses {
				head: on("headEnabled"),
				face: on("faceEnabled"),
				arms: on("armsIkEnabled"),
				hands: on("handsEnabled"),
				mouth: self.voice(),
			},
		}
	}

	/// ほかの動きに、声の口を足しているか。
	fn voice(&self) -> bool {
		self.targets()[0] && self.flag(&[RUN, "microphoneEnabled"]).unwrap_or(false)
	}

	/// 動きの行き先。U.N. Avatar (UNLink)、VMC、VRChat の順。
	pub fn targets(&self) -> [bool; 3] {
		let plain = self.engine() != Engine::Mic;
		[
			self.flag(&[RUN, "zenohEnabled"]).unwrap_or(false),
			plain && self.flag(&[RUN, "vmcEnabled"]).unwrap_or(false),
			plain && self.flag(&[RUN, "vrcOscEnabled"]).unwrap_or(false),
		]
	}

	/// この1件だけを書き換える。ほかの元は、いまのファイルの中身のまま残す。
	pub fn save(&mut self, store: &CoreProfileDocumentStore, overwrite: bool) -> Result<(), SaveError> {
		let mine = self.profile().map_err(SaveError::Io)?;
		let mut changed = false;
		let result = store.update(|doc| {
			match doc.profiles.iter_mut().find(|p| p.id == mine.id) {
				Some(disk) if !overwrite && self.saved.as_ref() != Some(disk) && !(self.is_new() && is_placeholder(disk)) => {
					changed = true;
					return Err(std::io::Error::other("changed elsewhere").into());
				}
				Some(disk) => *disk = mine.clone(),
				None => doc.profiles.push(mine.clone()),
			}
			Ok(())
		});
		match result {
			Ok(doc) => {
				let saved = doc
					.profiles
					.into_iter()
					.find(|p| p.id == self.id)
					.ok_or_else(|| SaveError::Io("not in the saved list".into()))?;
				*self = Self::from_saved(saved);
				Ok(())
			}
			Err(_) if changed => Err(SaveError::Changed),
			Err(error) => Err(SaveError::Io(format!("{error:#}"))),
		}
	}
}

/// 測って得た物だけを、`from` から `to` へ写す。試している途中のほかの変更は、写さない。
pub fn take_measured(to: &mut Profile, from: &Profile) -> Result<(), String> {
	let from = Source::from_saved(from.clone());
	let mut source = Source::from_saved(to.clone());
	for key in MEASURED {
		match from.get(&[RUN, MOD, key]) {
			Some(value) => source.set(&[RUN, MOD, key], value.clone()),
			None => source.remove(&[RUN, MOD, key]),
		}
	}
	*to = source.profile()?;
	Ok(())
}

fn object(value: &mut Json) -> &mut Map<String, Json> {
	if !value.is_object() {
		*value = Json::Object(Map::new());
	}
	value.as_object_mut().expect("just made an object")
}

pub fn read_one(store: &CoreProfileDocumentStore, id: &str) -> Result<Profile, String> {
	let doc = store.load().map_err(|e| format!("{e:#}"))?;
	doc.profiles
		.into_iter()
		.find(|p| p.id == id)
		.ok_or_else(|| "the settings file is gone".into())
}

/// 保存した物がまだ無い時に、保存庫が代わりに見せる1件か。
pub fn is_placeholder(profile: &Profile) -> bool {
	CoreProfileDocument::default().profiles.first() == Some(profile)
}

pub fn free_id(taken: impl Fn(&str) -> bool, base: &str) -> String {
	let plain: String = base
		.chars()
		.map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
		.collect();
	let stem = Some(plain.trim_matches('-'))
		.filter(|s| !s.is_empty())
		.unwrap_or("source")
		.to_string();
	(2..)
		.map(|n| format!("{stem}-{n}"))
		.find(|id| !taken(id))
		.expect("numbers do not run out")
}

// ───────── 片付けた物 ─────────

/// 以前の画面と同じ場所・同じ形なので、どちらで片付けても戻せる。
#[derive(Serialize, Deserialize)]
struct Record {
	version: u32,
	profile: Profile,
	sources: Vec<CoreProfileDocumentSource>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PutAway {
	file: PathBuf,
	pub id: String,
	pub name: String,
}

fn away_dir(store: &CoreProfileDocumentStore) -> PathBuf {
	store
		.conf_path()
		.parent()
		.unwrap_or_else(|| Path::new("."))
		.join("deleted_profiles")
}

/// 控えを書き終えてから、一覧から外す。保存していない変更も控えに残す。
pub fn put_away(store: &CoreProfileDocumentStore, source: &Source) -> Result<(), String> {
	let Some(saved) = &source.saved else { return Ok(()) };
	let latest = source.profile()?;
	let update = store.update(|doc| {
		let at = doc
			.profiles
			.iter()
			.position(|p| p.id == saved.id)
			.ok_or_else(|| std::io::Error::other("already gone"))?;
		if doc.profiles[at] != *saved {
			return Err(std::io::Error::other("changed elsewhere").into());
		}
		let sources = doc.profile_sources.iter().filter(|s| s.profile_id == saved.id).cloned().collect();
		write_new(
			&away_dir(store),
			&serde_json::to_vec(&Record {
				version: 1,
				profile: latest.clone(),
				sources,
			})?,
		)?;
		doc.profiles.remove(at);
		doc.profile_sources.retain(|s| s.profile_id != saved.id);
		Ok(())
	});
	update.map(|_| ()).map_err(|e| format!("{e:#}"))
}

/// 途中で止まっても、欠けたファイルを残さない。
fn write_new(dir: &Path, bytes: &[u8]) -> std::io::Result<()> {
	fs::create_dir_all(dir)?;
	let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
	let stem = format!("{}-{now}-0", std::process::id());
	let part = dir.join(format!("{stem}.tmp"));
	let written = fs::OpenOptions::new()
		.write(true)
		.create_new(true)
		.open(&part)
		.and_then(|mut file| {
			file.write_all(bytes)?;
			file.sync_all()
		});
	let done = written.and_then(|()| fs::hard_link(&part, dir.join(format!("{stem}.json"))));
	let _ = fs::remove_file(&part);
	done
}

fn read_record(file: &Path) -> Option<Record> {
	let record: Record = serde_json::from_slice(&fs::read(file).ok()?).ok()?;
	(record.version == 1 && !record.profile.id.is_empty() && record.sources.iter().all(|s| s.profile_id == record.profile.id))
		.then_some(record)
}

/// 新しく片付けた順。同じ物を何度も片付けていれば、最後の1つだけ。
pub fn list_away(store: &CoreProfileDocumentStore) -> Vec<PutAway> {
	let mut files: Vec<_> = fs::read_dir(away_dir(store))
		.into_iter()
		.flatten()
		.flatten()
		.map(|e| e.path())
		.filter(|p| p.extension().is_some_and(|e| e == "json"))
		.map(|p| (fs::metadata(&p).and_then(|m| m.modified()).unwrap_or(UNIX_EPOCH), p))
		.collect();
	files.sort_by(|a, b| b.cmp(a));
	let mut out: Vec<PutAway> = Vec::new();
	for (_, file) in files {
		if let Some(record) = read_record(&file)
			&& out.iter().all(|a| a.id != record.profile.id)
		{
			out.push(PutAway {
				file,
				id: record.profile.id,
				name: record.profile.name,
			});
		}
	}
	out
}

/// 一覧へ戻す。控えは残す。
pub fn put_back(store: &CoreProfileDocumentStore, item: &PutAway) -> Result<Source, String> {
	let record = read_record(&item.file).ok_or("the record cannot be read")?;
	let doc = store
		.update(|doc| {
			let clash = doc.profiles.iter().any(|p| p.id == record.profile.id)
				|| doc.profile_sources.iter().any(|s| record.sources.iter().any(|r| r.id == s.id));
			if clash {
				return Err(std::io::Error::other("the same one is already listed").into());
			}
			doc.profiles.push(record.profile.clone());
			doc.profile_sources.extend(record.sources.clone());
			Ok(())
		})
		.map_err(|e| format!("{e:#}"))?;
	doc.profiles
		.into_iter()
		.find(|p| p.id == item.id)
		.map(Source::from_saved)
		.ok_or_else(|| "not in the saved list".into())
}

pub fn sources_of(doc: CoreProfileDocument) -> Vec<Source> {
	doc.profiles.into_iter().map(Source::from_saved).collect()
}

#[cfg(test)]
mod tests {
	use super::*;

	fn store(dir: &Path) -> CoreProfileDocumentStore {
		let store = CoreProfileDocumentStore::from_user_dir(dir);
		for (id, name) in [("cam", "カメラ"), ("face", "表情")] {
			assert!(Source::create(id.into(), name).save(&store, false).is_ok());
		}
		store
	}

	#[test]
	fn legacy_destinations_survive_an_unrelated_save() {
		let dir = tempfile::tempdir().unwrap();
		let store = store(dir.path());
		let mut p = Source::from_saved(read_one(&store, "cam").unwrap());
		p.set(&[RUN, "zenohPlainTcpPort"], 47447);
		p.set(&[RUN, "zenohKeyExpr"], "custom/face");
		p.set(&[RUN, "zenohEnabled"], false);
		p.set(&[RUN, "vmcEnabled"], true);
		assert!(p.save(&store, false).is_ok());
		let mut saved = Source::from_saved(read_one(&store, "cam").unwrap());
		saved.set(&["name"], "Face");
		assert!(saved.save(&store, false).is_ok());
		let p = Source::from_saved(read_one(&store, "cam").unwrap());
		assert_eq!(p.targets(), [false, true, false]);
		assert_eq!(p.text(&[RUN, "zenohKeyExpr"]), "custom/face");
		assert_eq!(p.number(&[RUN, "zenohPlainTcpPort"]), Some(47447.));
	}

	#[test]
	fn saving_one_source_keeps_what_others_wrote() {
		let dir = tempfile::tempdir().unwrap();
		let store = store(dir.path());
		let mut mine = Source::from_saved(read_one(&store, "cam").unwrap());
		let mut other = Source::from_saved(read_one(&store, "face").unwrap());
		assert!(!mine.dirty());
		other.set(&["name"], "表情2");
		assert!(other.save(&store, false).is_ok());
		mine.set(&[RUN, MOD, "adaptiveBeta"], 0.3);
		assert!(mine.dirty() && mine.save(&store, false).is_ok() && !mine.dirty());
		assert_eq!(read_one(&store, "face").unwrap().name, "表情2");
		// 同じ物をほかで変えられていたら、黙って上書きしない。
		let mut late = Source::from_saved(read_one(&store, "cam").unwrap());
		mine.set(&["name"], "先");
		assert!(mine.save(&store, false).is_ok());
		late.set(&["name"], "後");
		assert!(matches!(late.save(&store, false), Err(SaveError::Changed)));
		assert_eq!(read_one(&store, "cam").unwrap().name, "先");
		assert!(late.save(&store, true).is_ok());
	}

	#[test]
	fn measured_posture_is_taken_in_without_losing_a_draft() {
		let dir = tempfile::tempdir().unwrap();
		let store = store(dir.path());
		let mut mine = Source::from_saved(read_one(&store, "cam").unwrap());
		mine.set(&["note"], "書きかけ");
		let mut measured = Source::from_saved(read_one(&store, "cam").unwrap());
		measured.set(&[RUN, MOD, "neutralCalibrationEnabled"], true);
		assert!(measured.save(&store, false).is_ok());
		mine.rebase(read_one(&store, "cam").unwrap());
		assert_eq!(mine.flag(&[RUN, MOD, "neutralCalibrationEnabled"]), Some(true));
		assert_eq!(mine.text(&["note"]), "書きかけ");
		assert!(mine.dirty() && mine.save(&store, false).is_ok());
	}

	#[test]
	fn the_first_source_can_be_saved_where_nothing_was_kept() {
		let dir = tempfile::tempdir().unwrap();
		let store = CoreProfileDocumentStore::from_user_dir(dir.path());
		let mut first = Source::sample("カメラ");
		assert!(first.save(&store, false).is_ok());
		assert!(!first.dirty() && read_one(&store, "default").unwrap().name == "カメラ");
	}

	#[test]
	fn putting_away_keeps_what_was_not_saved_yet() {
		let dir = tempfile::tempdir().unwrap();
		let store = store(dir.path());
		let mut source = Source::from_saved(read_one(&store, "face").unwrap());
		source.set(&["note"], "書きかけ");
		put_away(&store, &source).unwrap();
		let back = put_back(&store, &list_away(&store)[0]).unwrap();
		assert_eq!(back.text(&["note"]), "書きかけ");
	}

	#[test]
	fn a_source_put_away_comes_back_with_its_settings() {
		let dir = tempfile::tempdir().unwrap();
		let store = store(dir.path());
		let source = Source::from_saved(read_one(&store, "face").unwrap());
		put_away(&store, &source).unwrap();
		assert!(read_one(&store, "face").is_err());
		let kept = list_away(&store);
		assert_eq!((kept.len(), kept[0].name.as_str()), (1, "表情"));
		let back = put_back(&store, &kept[0]).unwrap();
		assert_eq!(back.profile().unwrap(), source.profile().unwrap());
		assert!(put_back(&store, &kept[0]).is_err());
	}

	#[test]
	fn the_kind_of_input_can_be_switched_and_back() {
		let mut s = Source::create("a".into(), "a");
		s.set_file("C:/x/Pose.PNG");
		assert_eq!((s.engine(), s.text(&[PIPE, "input"])), (Engine::File, "file-image"));
		for name in ["a.unmotion", "a.vrma", "a.GLB", "a.bvh", "a.anim"] {
			s.set_file(name);
			assert!(s.recorded(), "{name}");
		}
		s.set_engine(Engine::Phone);
		assert!(s.uses().face && !s.uses().hands);
		s.set_engine(Engine::Camera);
		assert_eq!(s.engine(), Engine::Camera);
		assert!(s.profile().is_ok());
	}
}
