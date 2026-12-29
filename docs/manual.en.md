# U.N. Motion User Manual

[日本語](manual.ja.md) · [README](../README.md)

## Quick start in 3 steps

1. **Open**: Extract the whole Windows ZIP and open `un-motion.exe` (or open it from UNPM).
2. **Start**: Press the gold button. To change the camera, use **Cameras & inputs → Connection**.
3. **Receive it in U.N. Avatar**: On the same PC, the motion arrives without any setup.

**Before updating** — Close the app and back up your settings. To go back, restore the previous version and its matching settings.

**Your camera picture never appears here, and is never sent.** All you see is a rabbit drawn from the tracked motion.

**Upgrading from an older version** — Update both sender and receiver to versions that support UNLink. Keeping your settings does not make a Zenoh-only app compatible. Enable U.N. Avatar in the output settings and match the motion name on both sides. To reach Avatar on another PC, enable LAN output and enter the pairing code in Avatar.

## Screens

### Live motion

Your motion becomes the rabbit in the sky. When a camera, an iPhone, and a microphone run together, colors show where each part comes from.

![Live motion](images/manual-home-en.png)

Use **Match posture** once and the motion settles. Raise both hands to the dotted pose and wait.

### Cameras & inputs

Choose on the left, change on the right. Changes to a running input take effect right away. Press **Save** to keep them, or **Undo changes** to go back.

![Cameras & inputs](images/manual-sources-en.png)

## FAQ

### Q1. The rabbit stays asleep
In **Cameras & inputs → Connection**, check that the connected camera is chosen. No picture arrives while another app is using the camera.

### Q2. My avatar does not move
On **Live motion**, check that the target says **Sending**. Then check that **Name of the motion** in **Cameras & inputs → Targets** matches the one in U.N. Avatar.

### Q3. Can the iPhone handle my face and the camera my hands?
1. Turn off **Expression** under **Tracked parts** for your webcam.
2. Add an input. Under **Connection**, choose **iPhone (Waidayo) / VMC** or **iPhone (iFacialMocap)**.
3. On your iPhone, send to this PC’s IP address and match the port shown. In Waidayo, use **Sub Send Motion**. In U.N. Motion, choose **Track expressions only**, save and start both inputs.

[Waidayo](images/source-waidayo-en.png) · [iFacialMocap](images/source-phone-en.png)

<details>
<summary>Details (inputs, tuning, controls, files, updates)</summary>

### Requirements
- Windows 10 or 11 (64-bit)

### Inputs
| Input | How to use it |
| --- | --- |
| Camera | 640 × 480 at 60 frames per second or more works best. Use a bright room and keep your palms in view. |
| iPhone (Waidayo) / VMC | In **Waidayo** on your iPhone, set **Sub Send Motion** to this PC’s IP address and match the receiving port (default 39539). Other VMC senders also use this input. |
| iPhone (iFacialMocap) | In **iFacialMocap**, enter this PC’s IP address and match the receiving port (default 49983). |
| Microphone only | Moves only the mouth, from your voice. Your voice is not recorded or sent. |
| Video, picture or motion | Videos need FFmpeg. Choose it in **Settings → Tools**. For motion files, see "Using motion from other apps" below. |

### Tuning
- If smiles or eye movements look small on your avatar, use **Tracked parts → Match expressions and eyes**. The window moves to the middle of the screen; press **Start** when you are ready, and it goes back when you finish. Hold each face it asks for about a second; a sound tells you when it moves on. There are eight, with no time limit, and you can skip any that is not noticed. Your relaxed face becomes zero and your fullest becomes the maximum. For cameras only.
- If the motion shakes, use a stronger **Smoothness**. If it lags, use a lighter one.
- When the picture is dark, moving hands smear, the camera is slow, or your hands often leave the picture, **Live motion** shows on the right what you can do, one thing at a time. It only looks at numbers such as brightness; the picture is never saved or sent.
- If moving hands smear, first make the room brighter. If that is not enough, set **Cameras & inputs → Connection → Shutter speed** to about 1/125 s. The camera is made more sensitive to keep the picture bright, so in a dim room it turns grainy. Stopping puts the camera back as it was. Cameras that cannot do this do not show the choice.
- What happens **when a part is lost** can be chosen for the head, arms, and hands. When your hands go under the desk or out of the picture, the arms can return to **the desk, your lap, or your sides**.
- Leaning toward the camera or sideways is sent to U.N. Avatar too. Where you are during the first second becomes your usual place. Change the amount with **Leaning toward the camera and sideways**; 0 turns it off.
- A heart, a wave, clapping, a circle over your head, or crossed arms in front of the camera is sent along with the motion as a sign. **Live motion** shows the sign it recognized. Hold a heart, circle or cross for about a second, wave with your palm toward the camera, and clap three times. Clothes close to your skin color make overlapping hands hard to see, so clapping may be missed. Turn off **Recognize hearts, waves and claps** if you do not need it. The receiving app must support signs for anything to happen.
- If the game or stream stutters, set **Load on this PC** to "Put the stream first". Motion is then read up to 30 times per second, which frees the CPU.
- If arm reach looks wrong, set **Camera view angle** to match your lens.

### Recording and playing motion
Use it for an idle pose while you are away, a greeting, or a dance.

1. Start an input and press **Record the motion** near the bottom of **Cameras & inputs**. It begins after a countdown.
2. Press **Finish recording**. The recording becomes a new input. It can be up to 10 minutes long.
3. Stop the original input and start the recorded one. If both run, the same receiver gets two motions.

- **Repeat** blends the end smoothly into the start. **Once** stops at the end.
- **Part to use** sets the start and end in seconds. The file itself does not change.
- Normally the recording is the motion as sent, with posture, mirroring and other settings already applied. Turn off **Record the motion as sent** to record before they are applied, so you can change them later. This suits development and tests.
- Only the motion is kept: no camera picture, sound, camera name, or time (the file name has the date and time).
- The mouth from "Move the mouth with your voice" is recorded too while you send to U.N. Avatar. To use your live voice during playback, turn it on for the recorded input.
- To delete a recording, put the input away, then delete the file in the folder that **Open the folder** shows.

### Using motion from other apps
Choose a motion file with **Choose a file**, and it plays like a recording. To save a recording for another app, use the buttons under **Save for other apps**.

| Type | Good for | Contains |
|---|---|---|
| `.vrma` | VRM avatars | body, fingers, expressions, eyes |
| `.anim` | Unity and VRChat avatar projects | body, fingers, expressions, eyes |
| `.bvh` | Blender and many other apps | body and fingers only |
| `.glb` | Blender, making games | the same as `.vrma` |

- Only the **Part to use** is saved. Motion recorded before the settings cannot be saved this way.
- `.anim` files must hold human (Humanoid) motion. Expressions go to blend shapes with ARKit names on a mesh called `Body`. Long motion makes a large file, so choose a short part.
- In `.bvh` and `.glb` files, the human body is found from the names of the bones. If it is not found, "This motion file cannot be read" appears.
- Different body sizes are matched by the length of the legs.

### Targets
- **U.N. Avatar**: sent over UNLink within this PC. For another PC, see "Sending to another PC" below.
- **Another app (VMC)**: `127.0.0.1:39539` by default.
- **VRChat**: sends expressions only, to avatars made for VRCFT.

### Sending to another PC
1. In **Cameras & inputs → Targets**, turn on "Send to another PC as well", save, and start. If Windows asks for permission, allow it on your home (private) network.
2. Get the code with **Copy** or **Show**, and enter the same code in U.N. Avatar on the other PC. Use one code for all your PCs.
3. In U.N. Avatar, choose this PC by its name or address.

- Motion is encrypted, and PCs with a different code receive nothing. The code has 12 characters; O and 0, and I, L and 1, count as the same.
- If someone else learns the code, press **Make a new one** and enter it on your other PCs again.
- If the address of this PC changes, U.N. Motion follows it by itself.
- You need this even if 1.4 or earlier reached another PC without any setting. Update both U.N. Motion and U.N. Avatar on both PCs.
- It uses UDP ports 47447 to 47462. The code is kept only in `settings.toml`, never in an input or a record.

### Keyboard (when not typing)
- `1` / `2` / `3`: Live motion / Cameras & inputs / Settings
- `Tab`, `Enter`: move to the next control, press it. On a slider, use `←` `→`
- `Ctrl+S`: save changes to the input
- `Esc`: dismiss a message

### When something stops
- If the camera is unplugged or taken by another app, motion returns once the camera is available again.
- An input that crashes or freezes is started again, up to 3 times in 10 minutes. If it still stops, a message stays on screen. Start it yourself, or see **Records** for the reason.
- If motion stops arriving, the **Live motion** heading says so.
- While you use another window, U.N. Motion flashes in the taskbar. Put an icon in the taskbar corner under **Settings** to get a Windows notification as well.
- Closing U.N. Motion stops every input and releases the camera.

### Putting away and bringing back
**Put away** only takes the input off the list. Bring it back from **Put away** below the list.

### Files (Windows)
- Settings: `%APPDATA%\UN Motion\settings.toml`
- Inputs: `%APPDATA%\UN Motion\profiles\`
- Put away: `%APPDATA%\UN Motion\deleted_profiles\`
- Recorded motion: `%APPDATA%\UN Motion\recordings\`
- Saved poses and logs: `%APPDATA%\UN Motion\logs\`
- Extra languages: `%LOCALAPPDATA%\UN Motion\languages\`

### Updates and recovery
- **Settings → About → Updates** opens UNPackageManager to check, update, or restore versions.
- If an interrupted update marker (`.unpm-transaction`) remains, U.N. Motion stops at startup and tells you so. Recover with standalone UNPackageManager.

</details>
