# 映像の認識

カメラ・画像・動画から体、顔、両手の点と表情の値を出す部分の説明。実装は `crates/un-motion-mediapipe-native`。

2.0.0 で、C++ の MediaPipe を DLL で呼ぶ方式と OpenCV をやめた。モデルは同じ物を使い、計算はすべて Rust で行う。選べる方式は 1 つだけで、DLL・モデルのファイル・環境変数はどれも要らない。

## モデル

`crates/un-motion-mediapipe-native/model/holistic_landmarker.task` を実行ファイルに埋め込む。

| 項目 | 値 |
| --- | --- |
| 配布元 | https://storage.googleapis.com/mediapipe-models/holistic_landmarker/holistic_landmarker/float16/latest/holistic_landmarker.task |
| 大きさ | 13,683,609 バイト |
| SHA256 | `e2dab61191e2dcd0a15f943d8e3ed1dce13c82dfa597b9dd39f562975a50c3f8` |
| 許諾 | Apache-2.0（`LICENSES/MediaPipe-Apache-2.0.txt`） |
| 手順の手本 | MediaPipe v0.10.35（`f8ef212d5c962c0e853db7e59d217056b187084b`） |

配布元の住所は「最新」を指すため、入れ替える時は SHA256 を必ず見比べる。

## 流れ

```text
画像 -> 体を探す（見失った時だけ） -> 体の点 -> 顔の点 -> 表情の値
                                             -> 左手の点
                                             -> 右手の点
```

- 顔と両手の位置は体の点から決める。前のコマの結果があれば、そこから切り抜く。
- 顔・左手・右手は互いを待たないので、既定では同時に計算する。プロファイルの `mediaPipeNumThreads = 1` で順番に計算する。
- 同時に計算する時は、前の画像の顔・手を計算しながら、次の画像の体を始める。順番に計算する時は重ねない。
- 顔や手を使わない設定なら、その計算を省く。
- 手のまわりの絵が前に計算した時から変わらなければ、手の計算を省いて前の答えを使う。使い続けるのは 200 ms まで。両手の計算が全体の約 7 割を占めるため。プロファイルの `mediaPipeReuseStillHands = false` で毎回計算する。
- 計算は CPU に合わせて AVX-512、AVX2、どちらも使わない版から自動で選ぶ。どれを使っても結果は計算誤差の範囲で同じ。

本体では専用のスレッドが認識を行う（`crates/un-motion-core/src/recognition_worker.rs`）。待たせておく画像は最新の 1 枚だけで、間に合わない時は古い画像を捨てる。カメラ・画像・動画のどれも同じ道を通る。

## 旧い設定

1.x のプロファイルにある次の項目は、読み込んだ時に無視し、次に保存した時に消える。利用者の操作は要らない。

- `mediaPipeRunningMode`、`mediaPipeHolisticEnabled`、`mediaPipeDelegate`
- `mediaPipeHolisticFlowLimiterEnabled`、`…MaxInFlight`、`…MaxInQueue`
- `modifier.postProcessRules.headFromFaceMatrix`（顔の行列は以前から届いておらず、効いていなかった）

`mediaPipeNumThreads` は 1 だけを残し、2 以上は既定（同時）として扱う。

## 確かめ方

```sh
cargo test --release -p un-motion-mediapipe-native
cargo xtask mediapipe pose-fixtures
cargo test --release -p un-motion-mediapipe-native speed -- --ignored --nocapture
```

`pose-fixtures` は `tests/pose` の画像を使う。特に次を見る。

- `pose-7.png`：両手の手の平が手前を向く。
- `pose-9.png`：両手の手の平が後ろを向く。
- `pose-T-wrist-front.png`：手首と手の向きが壊れない。
- `pose-U.png`、`pose-I.png`、`pose-T.png`：頭と体が安定する。

速さは、ほかの重い処理を止めて測る。測った値は [release-readiness.md](release-readiness.md) に記録する。
