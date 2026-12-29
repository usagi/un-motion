# U.N. Motion

**手を振ると、画面のうさぎも手を振る。**<br>
Wave at your webcam. Watch the rabbit wave back.

配信に映すのはアバターだけ。カメラの映像を見せずに、顔や手の動きがどこまで届いているか、うさぎの星座で確かめられます。

[UNPM で入れる](https://github.com/usagi/un-packagemanager/releases/latest) · [Windows x64 ZIP](https://github.com/usagi/un-motion/releases/latest) · [取扱説明書](docs/manual.ja.md) · [English manual](docs/manual.en.md) · [公式サイト](https://usagi.github.io/un-motion/)

![青は机のカメラで頭と両手、桃色は iPhone で表情を追う例](docs/images/manual-home.png)

*青は机のカメラで頭と両手、桃色は iPhone で表情を追う例（入力の再生例です）。*

**Webカメラひとつで、表情も手も。** 机のカメラに頭と両手を任せて、表情は iPhone で捉えることもできます。

- **Waidayo** は「iPhone（Waidayo）/ VMC」を選び、Waidayo の **Sub Send Motion** で送ります。
- **iFacialMocap** は「iPhone（iFacialMocap）」を選びます。

どちらも送信先をこの PC の IP アドレスにし、画面に表示された受信ポートに合わせます。U.N. Motion の iPhone 入力で「表情だけ受け取る」を選び、カメラの「追跡する部位」で「表情」をオフにします。

## カメラひとつで試す

単独版 UNPM で **U.N. Motion** を選ぶか、Windows x64 ZIP をすべて展開して `un-motion.exe` を開きます。

1. 「カメラ・入力」で使うカメラを選びます。
2. 金色のボタンを押して、片手を振ってみてください。
3. 同じ PC の U.N. Avatar で、アバターの手も動くことを確認します。

**カメラを使わない日にも。** 「つなぎ方」で「マイクだけ」を選べば、声に合わせて口を動かせます。顔は iPhone、腕はカメラ、口はマイクと分けることもできます。[入力を組み合わせる](docs/operation-guide.md)

**旧版からの更新**　旧 UNMF/Z と UNLink は直接通信できません。連携する場合は、送る側と受け取る側を一緒に更新してください。 [変更点と移行手順](docs/releases/2.0.0.md)

## 配信用 PC を分けているなら

「送り先」で「別の PC にも送る」をオンにし、受け取る U.N. Avatar と合言葉を合わせます。VMC 対応アプリにも動きを送れます。

### Quick start · Windows x64

Install **U.N. Motion** with [UNPM](https://github.com/usagi/un-packagemanager/releases/latest) or extract the ZIP and open `un-motion.exe`. Choose your webcam, press the gold button and wave. Check the motion in U.N. Avatar on the same PC. Only motion data is sent. For lip sync alone, choose the microphone-only input.

**One webcam can track both your face and hands.** You can also use an iPhone for expressions while your webcam tracks your head and hands. For **Waidayo**, choose **iPhone (Waidayo) / VMC** and enable **Sub Send Motion** in Waidayo. For **iFacialMocap**, choose **iPhone (iFacialMocap)**. Send to this PC’s IP address and match the port shown. Choose **Track expressions only** for the iPhone input and turn off **Expression** under **Tracked parts** for the webcam.

Update both ends of a legacy UNMF/Z connection to UNLink.

[カメラの選び方](docs/operation-guide.md#カメラについて) · [更新と復元](docs/update-and-recovery.md) · [開発者向け](docs/development-guidelines.md)

## License

[MIT](LICENSE)

Third-party components keep their own licenses. See [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

## Author

[usagi / USAGI.NETWORK](https://usagi.network)

## ライセンスと公式ブランド

自作のコード、テーマ、操作を示すピクトグラムは MIT です。公式名称、公式・製品ロゴ、アプリアイコン（トレイ画像を含む）は別扱いです。公式版の利用・無改変での再配布（権利表示を保持）、ソースに含めたままの複製と手元でのビルド、紹介・レビュー・サポート・互換性説明での事実に即した掲載ができます。ロゴとアイコンは縦横比を保つ縮小を除き加工せず、公式提供や提携と誤認させないでください。改変版や独自ビルドの配布には独自の名称とアイコンを使い、公式ロゴを配布者の目印にせず、出典を残してください。ブランド素材単体の再配布・改変・転用には別途許諾が必要です。法令上の利用や既存の許諾を制限しません。独立作品と第三者素材にはそれぞれの条件が適用されます。

## License and official branding

Our code, themes and action pictograms are MIT licensed. Official names, brand and product logos and app icons (including tray icons) are separate. You may use and redistribute official releases unchanged with notices intact, copy the assets as part of the source and build locally, and use them for accurate identification in coverage, reviews, support or compatibility guides. Keep logos and icons unchanged except for proportional downscaling. Do not imply endorsement. When distributing a modified or independent build, use your own name and icons, retain attribution and do not use official logos as your branding. Standalone redistribution, modification or reuse of brand assets requires separate permission. Statutory rights and prior permissions remain unaffected. Standalone works and third-party assets retain their own terms.
