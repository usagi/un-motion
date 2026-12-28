# アーキテクチャ

U.N. Motion は desktop-first の motion capture / motion routing application です。GUI entrypoint は `apps/un-motion`（UNUIT のネイティブ窓）で、local Core HTTP API を持つ `un-motion-capturer` process を起動・管理します。

## CoreSplit の目標

Project CoreSplit は、リアルタイムの motion 処理を GUI から分離します。

```text
un-motion-capturer.exe
  選択 profile を所有し、local Core HTTP API、capture、inference、output を実行する

un-motion.exe
  動きの表示、profile editor、capturer manager、settings、logs を提供する
```

core crate と runtime worker は GUI から独立させます。GUI は window と settings view を持ってよいですが、UDP socket、motion frame stream tick、output worker、packet-level telemetry を所有しません。

## プロダクト境界

現在の runtime shape は CoreSplit です。

- `un-motion-capturer.exe` は runtime lifecycle、local Core HTTP API、input acquisition、Engine 実行、`UNMotionFrame` 生成、Modifier、Output worker、telemetry snapshot を所有します。
- `un-motion.exe` は settings、profile editing、Capturer process の launch / stop / restart、logs、monitoring を所有します。
- GUI は UDP socket、output worker、packet-level telemetry、MediaPipe runtime state を直接持ちません。

## 推定エンジン方針

U.N. Motion の主経路は MediaPipe のモデルによる姿勢推定です。計算は Rust だけで行い、DLL や Web 版は使いません（[詳細](recognition-engine.md)）。すべての入力は `UNMotionFrame` 出力契約に正規化してから Modifier / Output に渡します。

```text
Input -> ImageFrame -> 最新 1 枚 -> 認識
      -> MediaPipe post-process -> UNMotionFrame -> Modifier -> Output
```

代替 engine を追加する場合も、次の境界を実装します。

```text
ImageInferenceEngine<ImageFrame -> raw output>
FrameProcessor<(ImageFrame, raw output) -> UNMotionFrame>
```

MediaPipe post-process (`un-motion-engine-mediapipe-post-process`) は `UNMotionFrame` の header に `stream_id`、`coordinate_space = UNMotion` を一貫して埋めます。`stream_id` には Capturer の `source_id` を入れるため、`un-motion/frame/v2/<stream-id>` の topic で複数 Capturer を区別できます。

古い `PoseEngine` interface、Dummy engine、ONNX RTMPose placeholder は product architecture ではありません。代替 engine を再導入する場合は component pipeline と明示的な post-process contract を使います。

## データフロー

Capturer の正式な内部経路は次の 1 本です。

```text
Input -> Engine(MediaPipe + post-process) -> UNMotionFrame -> Modifier -> Output
```

`UNMotionFrame` が内部の単一 frame 契約です。`UNMF/Z` は Zenoh transport、`VMC/UDP` は OSC transport にすぎません。どちらの Output も同じ Modifier 適用後の `UNMotionFrame` を受けます。

Output が MediaPipe raw output や post-process 内部値を直接読む経路、または VMC だけが `UNMotionFrame` を迂回する経路は正式経路ではありません。

カメラ・画像・動画の場合:

```text
Input component
  webcam-directshow | webcam-mediafoundation | file-image | file-video
        |
        v
ImageFrame
        |
        v
[Engine] 認識
        |
        v
MediaPipe post-process (Engine 内部)
        |  (UNMotionFrame v1.1: stream_id = Capturer source_id)
        v
UNMotionFrame
        |
        v
[Modifier] Smoothing / Mirror / Calibration / BoneFilter
        |
        v
[Output]
        +---- UNMF/Z  : UNMotionFrame を publish
        +---- VMC/UDP : 最後の境界で UNMotionFrame を OSC packet へ変換
        +---- VRC (VRCFT) / OSC : Face signal を VRChat OSC Avatar Parameters へ変換
```

VRC (VRCFT) / OSC output は issue-4 の範囲では Face signal のみを扱います。詳細は [VRC (VRCFT) / OSC Output](vrc-osc-output.md) に固定します。

## Web カメラ backend 方針

カメラ入力は Windows の `webcam-directshow` だけです。

DirectShow (`ccap-rs`) は OBS 仮想カメラなどの DirectShow device 互換性と、解像度 / FPS / PixelFormat の明示指定を重視しています。

MediaFoundation のカメラ入力はありません。保存済みの設定に `webcam-mediafoundation` が残っている時は、始めずに、DirectShow を使うよう知らせます。開発用の `un-motion-native-camera-probe` は、`nokhwa` での機器一覧と撮影に対応しています。

## protocol 入力

VMC / iFacialMocap 受信を Capturer 入力として使う場合も同じです。protocol decoder が Engine 境界として動作し、`UNMotionFrame` を生成します。

```text
VMC input          -> VMC decoder          -> UNMotionFrame -> Modifier -> Output
iFacialMocap input -> iFacialMocap decoder -> UNMotionFrame -> Modifier -> Output
```

Modifier は Zenoh / VMC のどちらの出力経路にも同じ意味で適用されます。Profile の `runtime_selection.modifier.*_enabled` を single source of truth とし、Engine は必要な情報を `UNMotionFrame` へ詰めてから、Modifier が出力直前に subset を切ります。

Capturer は runtime mux / fusion state を持ちません。複雑な合成、優先度、blend、TTL は将来の UNMotionSynthesizer 側で扱い、Capturer には `UNMotionFrame` stream として入力します。

## UNMF/Z

UNMotionFrame/Zenoh (UNMF/Z) 出力は `un-motion/frame/v2` を既定 key とします。`runtime_selection.zenohTopicMode` で次の 3 モードを切り替えます。

同じPCの中では、決まった16個の席で落ち合う。席は、Windowsでは名前付きパイプ。追加設定は要らない。
ネットワークの番号を使わないので、Windowsはファイアウォールの許可を求めない。自動探索（UDP multicast）は使わない。
規約と実装は `un-motion-frame-zenoh` の `local` モジュールにある。

- 動きを送る側（U.N. Motion など）は `Role::Sender`、受け取るだけの側（U.N. Avatar の描画など）は `Role::Receiver` で開く。
- 版1 しか読めないアプリへは、profile の `runtime_selection.zenohV1Enabled` を `true` にすると、版1 の写しも送る。既定は送らない。
- U.N. Avatar 2 系など、自動探索だけを使う以前のアプリとは、同じPCでもつながらない。

別のPCへ送る時は「別の PC にも送る」（`runtime_selection.zenohLanEnabled`）を有効にすると、同じ合言葉を持つPCを QUIC で待つ（`un-motion-frame-zenoh` の `lan` モジュール）。

- 合言葉は `settings.toml` の `lanCode` に、アプリ全体で1つだけ置く。人に渡しうる profile、ログ、snapshot には出さない。
- 番号は UDP `47447`〜`47462` から空いた物を自動で選ぶ。複数のCapturerが同時に待てる。開き直す時は同じ番号を使う。
- 5秒おきにPCの住所を見て、変わっていれば証明書を作り直して待ち直す。
- 待てない時も、同じPCの中へは送り続ける。理由は `output_telemetry.zenoh.lan_error` に出る。
- 待つ口を選ぶ時は `settings.toml` に `lanListenAddress` を書く。`127.0.0.1` にすると、LANへは何も出さない（検査用）。
- 合言葉も暗号化も無い TCP は、profile の `runtime_selection.zenohPlainTcpPort` を書いた時だけ `0.0.0.0` で開く。画面には出さない。版1 や外のアプリのための物で、bind失敗は起動エラーとして扱う。

受け取る側は、同じ合言葉を入れ、知らせに出るPC名か、画面に出る住所を選ぶ。入力が複数あると、同じPC名で番号だけが違う知らせが並ぶので、
受け取る側はその全部へつなぐ。家の中の LAN 向けであり、インターネットへのport転送は想定しない。

- `TopicMode::Frame`: 1 key に集約する。
- `ByPrimarySource`: primary source ごとに分ける。
- `ByStreamId`: `stream_id` ごとに分ける。

送る時の決まり:

- 骨・目・手首・指は、すべて同じ軸を使う。正面は `+Z`、本人の右は `+X`、上は `+Y`。
- 目の向きは、表情の点数 1.0 を 35 度とみなして `eyes` へ書く。目が見えない時は送らず、`parts.eyes.absence` に理由を書く。
- 声の口は `mouth` へ書く。カメラの口は表情のまま。
- 休みの姿勢で埋めた骨は `Fallback`、見失って保っている手は `parts.*_hand` に `Held` と経過時間を書く。力を抜いた形で埋めた手は `Fallback` と、見えない理由を書く。
- 乗り出しは `body.humanoid.root.translation` に、座り位置からのずれとして `ShoulderWidth` で書く。左右 (`x`) と前後 (`z`) だけで、回転は付けない。止める時は 0 へ戻してから外す。VMC へは送らない。`Normalized` の位置は U.N. Avatar が使わない。

payload は Protocol Buffers です。`stream_id` は publish する Capturer の `source_id` を使います。`expected_dt_ns = 1_000_000_000 / fps` は worker 側で詰めます。

### 合図

カメラの入力は、ハート・手を振る・拍手・頭の上の丸・腕の×を見分け、`metadata.extensions` に1つ添える。UNMF の形は変えない。

- `namespace` は `network.usagi.unmotion`、`name` は `sign`、`value` は `{"name":"heart","count":3,"held":true}`。名前は `heart`・`wave`・`clap`・`maru`・`batsu`。
- `count` は、合図が成り立つたびに 1 増える。続けている間は増えない。入力を開き直しても同じプロセスの中では戻らず、プロセスが変われば `sender_id` も変わる。
- 合図がまだ無い時も `name` を空にして毎回送り、終わった後も最後の値を送り続ける（`held` だけ `false`）。最新の1枚だけを読む受け手も、取りこぼさない。
- `count` は、名前を問わない1つの通し番号。
- 受け手は `sender_id` と `stream_id` の組ごとに `count` を覚え、増えた時に1回だけ動く。2つ以上増えていても、最後の `name` で1回だけ。初めて見た値と、前より小さい値では、動かずに覚え直す。
- `held` は、`count` が増えたのと同じフレームから `true` になる。`true` のまま動きが途切れたら、受け手は1秒で終わったとみなす。
- 名前は英小文字で固定し、意味は変えない。後から増えることがあるので、知らない名前は無視する。
- 続けて出すまでの間隔は、受け手が演出ごとに決める。
- 設定で切った時、カメラ以外の入力、録った動きの再生では、この欄が無い。VMC へは送らない。
- 見分けは `un-motion-engine-mediapipe-post-process` の `sign.rs`。まちがって出さない方を優先し、形は 0.4〜0.6 秒保つこと、手を振るのは4回の折り返し、拍手は3回を求める。

## 動きの記録と再生

- 記録は2種類あり、ファイルの先頭の印で見分ける。既定は「送る通り」で、Modifier と声の口をかけた、送る直前と同じ動き。もう一つは、入力が出した直後の動き。設定を変えて試す開発用で、`begin` に `"asSent": false` を渡す。
- どちらも、かけるのは記録のスレッドで、送る側を待たせない。
- 再生は `pipelineComponents.input = "file-motion"` の入力になり、カメラなどと同じ Modifier と Output を通る。「送る通り」の記録から入力を作る時は、窓が Modifier の設定を空にするので、二重にかからない。
- 形は `un-motion-record` の `clip.rs` にある。約 1 秒ごとの塊を zlib で縮める。途中で落ちても、書き終えた塊までは読める。
- 動き以外は残さない。`sources`・`metadata`・`stream_id`・時刻は、書く前に消す。座標の種類は残す。
- 書くのは別のスレッドで、認識と送信を待たせない。1 回は最長 10 分。
- 入口は `POST /api/runtime/recording/begin`（`{"name": …}`）と `/end`。置き場所は設定フォルダーの `recordings` に限る。
- くり返す時は、終わりの 0.5 秒と始まりの 0.5 秒を重ねてつなぐ。使う所は `inputStartSeconds`・`inputEndSeconds`、回数は `inputRepeat`。

### ほかのアプリの動き

`.vrma`・`.glb`・`.bvh`・`.anim` は、`un-motion-record` の `exchange.rs` が、`moves.rs` の `Moves`（毎秒 60 コマ、T ポーズからの回転）を通して読み書きする。読んだ物はその場で「送る通り」の記録に変わるので、再生から先は同じ。

- 書く骨組みは、`moves::BODY` の棒人間 1 つ。glTF と BVH は x を裏返した右手系で、正面は +Z。
- `rig.rs` は、よそのアプリの骨組みを読む係。骨の名前と親子から体を見つけ、腕と脚と指を伸ばした向きを基準に取り直す。VRM の骨の割り当てがあれば、それを使う。
- まばたきと口の開きは、`.vrma` では VRM の決まった名前だけに書く。ARKit の表情を持つモデルで、2 重にかからないようにするため。
- `.anim` は、Unity の `RootT`・`RootQ` とマッスルを `anim.rs` で計算する。`muscles.rs` は、この棒人間から Unity 2022.3 が作った Avatar の値。棒人間を変えたら測り直す。
- BVH の根の `OFFSET` は 0 にし、高さは動きの方に入れる。`OFFSET` を足すアプリと足さないアプリがあるため。

## VTuber 向けの優先経路

実用上の VTuber path は Head / Face / Hands / Arms を優先します。

Hands は MediaPipe HandLandmarker output と設定された camera diagonal view angle から camera-space hand target を推定します。Arms は shoulders を anchor とし、elbow / wrist の arm motion を出します。Torso は shoulder / hip body landmarks を持ち、`Chest` を動かします。Legs は hip / knee / ankle から hips と upper/lower leg bones を動かします。Feet は ankle / heel / foot-index から foot / toe bones を動かします。

下半身 modifier は、v1 では上半身 VTuber path より優先度を下げます。

VMC output では、lower-arm の主方向を elbow-to-wrist geometry に合わせ、MediaPipe hand `palm.normal` は forearm 軸まわりの wrist twist としてだけ混ぜます。Hand orientation は `palm.forward` を主軸、`palm.normal` を hand bone local `-Y` の手の平軸として扱います。

## 複数 source の境界

Capturer の責務は 1 profile の入力を `UNMotionFrame` stream に正規化し、Modifier と Output へ渡すことです。複数 Capturer / 複数 source の優先度合成や blend は Capturer 外の上位層で扱います。

## crate の役割

- `un-motion-frame`: 外部の portable frame schema。
- `un-motion-core`: UI runtime に依存しない frame logic と API runtime。
- `un-motion-interfaces`: image、queue、processor、output interface。
- `un-motion-pipeline`: queue 実装と image inference pipeline。
- `un-motion-input-file-image`: still image input。
- `un-motion-input-file-video`: ffmpeg-backed video input。
- `un-motion-record`: 動きの記録ファイル（`.unmotion`）の読み書きと再生。`.vrma`・`.glb`・`.bvh`・`.anim` との変換。
- `un-motion-input-ifacialmocap`: iFacialMocap UDP/TCP receiver と `UNMotionFrame` conversion。
- `un-motion-input-webcam-directshow`: Windows DirectShow webcam input。
- `un-motion-engine-mediapipe-post-process`: MediaPipe raw output から frame を生成する。
- `un-motion-mediapipe-native`: MediaPipe のモデルを内蔵し、画像から体・顔・手の点を出す。
- `un-motion-input-vmc`: OSC over UDP receiver と external mocap stream decoder。
- `un-motion-output-vmc`: VMC OSC packet output。
- `un-motion-frame-zenoh`: `un-motion-frame` workspace で管理する外部 crate。Zenoh Pub/Sub の wire convention と `Publisher` / `Subscriber` utility を提供します。

## GUI 依存境界

core crate に GUI の依存を入れません。

```text
apps/un-motion
  UNUIT の窓と GUI lifecycle を所有する

crates/un-motion-*
  portable data、input adapter、output adapter、pure logic を所有する
```
