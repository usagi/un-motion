//! Unity の人体の動き（マッスル）と、骨の回転の対応。
//!
//! `moves::BODY` の棒人間から Unity 2022.3 が作った Avatar の値を写した物。並びも同じ。
//! ここを手で変えない。棒人間を変えたら、Unity で測り直す。

use crate::quat::Q;

/// 1 つの骨。回転は `pre * 振り(y, z) * ひねり(x) * post⁻¹`。
pub(crate) struct Axes {
	pub pre: Q,
	pub post: Q,
	pub sign: [f32; 3],
	/// x、y、z の順の、マッスルの名前と、-1 と 1 の時の角度。
	pub muscles: [Option<(&'static str, f32, f32)>; 3],
}

#[rustfmt::skip]
pub(crate) const AXES: [Axes; crate::moves::JOINTS] = [
	Axes { pre: [-0.5, -0.5, 0.5, 0.5], post: [-0.5, -0.5, 0.5, 0.5], sign: [1., 1., 1.], muscles: [None, None, None] },
	Axes { pre: [-0.5, -0.5, 0.5, 0.5], post: [-0.5, -0.5, 0.5, 0.5], sign: [1., 1., 1.], muscles: [Some(("Spine Twist Left-Right", -40., 40.)), Some(("Spine Left-Right", -40., 40.)), Some(("Spine Front-Back", -40., 40.))] },
	Axes { pre: [-0.5, -0.5, 0.5, 0.5], post: [-0.5, -0.5, 0.5, 0.5], sign: [1., 1., 1.], muscles: [Some(("Chest Twist Left-Right", -40., 40.)), Some(("Chest Left-Right", -40., 40.)), Some(("Chest Front-Back", -40., 40.))] },
	Axes { pre: [0.5428824, 0.4530768, -0.5428824, -0.4530768], post: [0.5428824, 0.4530768, -0.5428824, -0.4530768], sign: [1., 1., 1.], muscles: [Some(("UpperChest Twist Left-Right", -20., 20.)), Some(("UpperChest Left-Right", -20., 20.)), Some(("UpperChest Front-Back", -20., 20.))] },
	Axes { pre: [-0.5, -0.5, 0.5, 0.5], post: [-0.5, -0.5, 0.5, 0.5], sign: [1., 1., 1.], muscles: [Some(("Neck Turn Left-Right", -40., 40.)), Some(("Neck Tilt Left-Right", -40., 40.)), Some(("Neck Nod Down-Up", -40., 40.))] },
	Axes { pre: [-0.5, -0.5, 0.5, 0.5], post: [-0.5, -0.5, 0.5, 0.5], sign: [1., 1., 1.], muscles: [Some(("Head Turn Left-Right", -40., 40.)), Some(("Head Tilt Left-Right", -40., 40.)), Some(("Head Nod Down-Up", -40., 40.))] },
	Axes { pre: [0., 0., 1., 0.], post: [0., 0., 1., 0.], sign: [1., 1., -1.], muscles: [None, Some(("Left Shoulder Front-Back", -15., 15.)), Some(("Left Shoulder Down-Up", -15., 30.))] },
	Axes { pre: [0.2442102, 0., 0.9112322, -0.3316885], post: [0., 0., 1., 0.], sign: [1., 1., -1.], muscles: [Some(("Left Arm Twist In-Out", -90., 90.)), Some(("Left Arm Front-Back", -100., 100.)), Some(("Left Arm Down-Up", -60., 100.))] },
	Axes { pre: [0.4544878, 0.5417018, 0.5417018, -0.4544878], post: [0., 0.7071068, 0.7071068, 0.], sign: [1., 1., -1.], muscles: [Some(("Left Forearm Twist In-Out", -90., 90.)), None, Some(("Left Forearm Stretch", -80., 80.))] },
	Axes { pre: [0., 0., 1., 0.], post: [0., 0., 1., 0.], sign: [1., 1., -1.], muscles: [None, Some(("Left Hand In-Out", -40., 40.)), Some(("Left Hand Down-Up", -80., 80.))] },
	Axes { pre: [0., 0., 0., 1.], post: [0., 0., 0., 1.], sign: [1., 1., 1.], muscles: [None, Some(("Right Shoulder Front-Back", -15., 15.)), Some(("Right Shoulder Down-Up", -15., 30.))] },
	Axes { pre: [0., -0.2442102, -0.3316885, 0.9112322], post: [0., 0., 0., 1.], sign: [-1., 1., 1.], muscles: [Some(("Right Arm Twist In-Out", -90., 90.)), Some(("Right Arm Front-Back", -100., 100.)), Some(("Right Arm Down-Up", -60., 100.))] },
	Axes { pre: [-0.5417018, -0.4544878, -0.4544878, 0.5417018], post: [-0.7071068, 0., 0., 0.7071068], sign: [-1., 1., 1.], muscles: [Some(("Right Forearm Twist In-Out", -90., 90.)), None, Some(("Right Forearm Stretch", -80., 80.))] },
	Axes { pre: [0., 0., 0., 1.], post: [0., 0., 0., 1.], sign: [1., 1., 1.], muscles: [None, Some(("Right Hand In-Out", -40., 40.)), Some(("Right Hand Down-Up", -80., 80.))] },
	Axes { pre: [-0.6123892, 0.3535244, -0.6123892, 0.3535244], post: [-0.5, 0.5, -0.5, 0.5], sign: [1., 1., 1.], muscles: [Some(("Left Upper Leg Twist In-Out", -60., 60.)), Some(("Left Upper Leg In-Out", -60., 60.)), Some(("Left Upper Leg Front-Back", -90., 50.))] },
	Axes { pre: [-0.0616696, 0.7044125, -0.0616696, 0.7044125], post: [-0.5, 0.5, -0.5, 0.5], sign: [1., 1., -1.], muscles: [Some(("Left Lower Leg Twist In-Out", -90., 90.)), None, Some(("Left Lower Leg Stretch", -80., 80.))] },
	Axes { pre: [-0.5, 0.5, -0.5, 0.5], post: [-0.5, 0.5, -0.5, 0.5], sign: [1., 1., 1.], muscles: [None, Some(("Left Foot Twist In-Out", -30., 30.)), Some(("Left Foot Up-Down", -50., 50.))] },
	Axes { pre: [0.7071068, 0., 0.7071068, 0.], post: [0.7071068, 0., 0.7071068, 0.], sign: [1., 1., 1.], muscles: [None, None, Some(("Left Toes Up-Down", -50., 50.))] },
	Axes { pre: [-0.6123892, 0.3535244, -0.6123892, 0.3535244], post: [-0.5, 0.5, -0.5, 0.5], sign: [-1., -1., 1.], muscles: [Some(("Right Upper Leg Twist In-Out", -60., 60.)), Some(("Right Upper Leg In-Out", -60., 60.)), Some(("Right Upper Leg Front-Back", -90., 50.))] },
	Axes { pre: [-0.0616696, 0.7044125, -0.0616696, 0.7044125], post: [-0.5, 0.5, -0.5, 0.5], sign: [-1., 1., -1.], muscles: [Some(("Right Lower Leg Twist In-Out", -90., 90.)), None, Some(("Right Lower Leg Stretch", -80., 80.))] },
	Axes { pre: [-0.5, 0.5, -0.5, 0.5], post: [-0.5, 0.5, -0.5, 0.5], sign: [1., -1., 1.], muscles: [None, Some(("Right Foot Twist In-Out", -30., 30.)), Some(("Right Foot Up-Down", -50., 50.))] },
	Axes { pre: [0.7071068, 0., 0.7071068, 0.], post: [0.7071068, 0., 0.7071068, 0.], sign: [1., 1., 1.], muscles: [None, None, Some(("Right Toes Up-Down", -50., 50.))] },
	Axes { pre: [0.2664667, 0.6433071, 0.5766904, -0.4272935], post: [0.2705982, 0.6532815, 0.6532815, -0.2705982], sign: [-1., -1., 1.], muscles: [None, Some(("LeftHand.Thumb.Spread", -25., 25.)), Some(("LeftHand.Thumb.1 Stretched", -20., 20.))] },
	Axes { pre: [0.1372241, 0.6936639, 0.6936639, -0.1372241], post: [0.270598, 0.6532815, 0.6532815, -0.270598], sign: [-1., 1., 1.], muscles: [None, None, Some(("LeftHand.Thumb.2 Stretched", -40., 35.))] },
	Axes { pre: [0.1372241, 0.6936639, 0.6936639, -0.1372241], post: [0.270598, 0.6532815, 0.6532815, -0.270598], sign: [-1., 1., 1.], muscles: [None, None, Some(("LeftHand.Thumb.3 Stretched", -40., 35.))] },
	Axes { pre: [0.0764021, 0., 0.9550267, -0.286508], post: [0., 0., 1., 0.], sign: [-1., -1., -1.], muscles: [None, Some(("LeftHand.Index.Spread", -20., 20.)), Some(("LeftHand.Index.1 Stretched", -50., 50.))] },
	Axes { pre: [0., 0., 0.9496287, -0.3133775], post: [0., 0., 1., 0.], sign: [-1., 1., -1.], muscles: [None, None, Some(("LeftHand.Index.2 Stretched", -45., 45.))] },
	Axes { pre: [0., 0., 0.9496287, -0.3133775], post: [0., 0., 1., 0.], sign: [-1., 1., -1.], muscles: [None, None, Some(("LeftHand.Index.3 Stretched", -45., 45.))] },
	Axes { pre: [0.038285, 0., 0.9571241, -0.2871372], post: [0., 0., 1., 0.], sign: [-1., -1., -1.], muscles: [None, Some(("LeftHand.Middle.Spread", -7.5, 7.5)), Some(("LeftHand.Middle.1 Stretched", -50., 50.))] },
	Axes { pre: [0., 0., 0.9496287, -0.3133775], post: [0., 0., 1., 0.], sign: [-1., 1., -1.], muscles: [None, None, Some(("LeftHand.Middle.2 Stretched", -45., 45.))] },
	Axes { pre: [0., 0., 0.9496287, -0.3133775], post: [0., 0., 1., 0.], sign: [-1., 1., -1.], muscles: [None, None, Some(("LeftHand.Middle.3 Stretched", -45., 45.))] },
	Axes { pre: [-0.038285, 0., 0.9571241, -0.2871372], post: [0., 0., 1., 0.], sign: [-1., 1., -1.], muscles: [None, Some(("LeftHand.Ring.Spread", -7.5, 7.5)), Some(("LeftHand.Ring.1 Stretched", -50., 50.))] },
	Axes { pre: [0., 0., 0.9496287, -0.3133775], post: [0., 0., 1., 0.], sign: [-1., 1., -1.], muscles: [None, None, Some(("LeftHand.Ring.2 Stretched", -45., 45.))] },
	Axes { pre: [0., 0., 0.9496287, -0.3133775], post: [0., 0., 1., 0.], sign: [-1., 1., -1.], muscles: [None, None, Some(("LeftHand.Ring.3 Stretched", -45., 45.))] },
	Axes { pre: [-0.0764021, 0., 0.9550267, -0.286508], post: [0., 0., 1., 0.], sign: [-1., 1., -1.], muscles: [None, Some(("LeftHand.Little.Spread", -20., 20.)), Some(("LeftHand.Little.1 Stretched", -50., 50.))] },
	Axes { pre: [0., 0., 0.9496287, -0.3133775], post: [0., 0., 1., 0.], sign: [-1., 1., -1.], muscles: [None, None, Some(("LeftHand.Little.2 Stretched", -45., 45.))] },
	Axes { pre: [0., 0., 0.9496287, -0.3133775], post: [0., 0., 1., 0.], sign: [-1., 1., -1.], muscles: [None, None, Some(("LeftHand.Little.3 Stretched", -45., 45.))] },
	Axes { pre: [0.6433071, 0.2664667, 0.4272935, -0.5766904], post: [-0.6532815, -0.2705982, -0.2705982, 0.6532815], sign: [1., -1., -1.], muscles: [None, Some(("RightHand.Thumb.Spread", -25., 25.)), Some(("RightHand.Thumb.1 Stretched", -20., 20.))] },
	Axes { pre: [0.6936639, 0.1372241, 0.1372241, -0.6936639], post: [-0.6532815, -0.270598, -0.270598, 0.6532815], sign: [1., 1., -1.], muscles: [None, None, Some(("RightHand.Thumb.2 Stretched", -40., 35.))] },
	Axes { pre: [0.6936639, 0.1372241, 0.1372241, -0.6936639], post: [-0.6532815, -0.270598, -0.270598, 0.6532815], sign: [1., 1., -1.], muscles: [None, None, Some(("RightHand.Thumb.3 Stretched", -40., 35.))] },
	Axes { pre: [0., 0.0764021, 0.286508, -0.9550267], post: [0., 0., 0., 1.], sign: [1., -1., 1.], muscles: [None, Some(("RightHand.Index.Spread", -20., 20.)), Some(("RightHand.Index.1 Stretched", -50., 50.))] },
	Axes { pre: [0., 0., 0.3133775, -0.9496287], post: [0., 0., 0., 1.], sign: [1., 1., 1.], muscles: [None, None, Some(("RightHand.Index.2 Stretched", -45., 45.))] },
	Axes { pre: [0., 0., 0.3133775, -0.9496287], post: [0., 0., 0., 1.], sign: [1., 1., 1.], muscles: [None, None, Some(("RightHand.Index.3 Stretched", -45., 45.))] },
	Axes { pre: [0., 0.038285, 0.2871372, -0.9571241], post: [0., 0., 0., 1.], sign: [1., -1., 1.], muscles: [None, Some(("RightHand.Middle.Spread", -7.5, 7.5)), Some(("RightHand.Middle.1 Stretched", -50., 50.))] },
	Axes { pre: [0., 0., 0.3133775, -0.9496287], post: [0., 0., 0., 1.], sign: [1., 1., 1.], muscles: [None, None, Some(("RightHand.Middle.2 Stretched", -45., 45.))] },
	Axes { pre: [0., 0., 0.3133775, -0.9496287], post: [0., 0., 0., 1.], sign: [1., 1., 1.], muscles: [None, None, Some(("RightHand.Middle.3 Stretched", -45., 45.))] },
	Axes { pre: [0., -0.038285, 0.2871372, -0.9571241], post: [0., 0., 0., 1.], sign: [1., 1., 1.], muscles: [None, Some(("RightHand.Ring.Spread", -7.5, 7.5)), Some(("RightHand.Ring.1 Stretched", -50., 50.))] },
	Axes { pre: [0., 0., 0.3133775, -0.9496287], post: [0., 0., 0., 1.], sign: [1., 1., 1.], muscles: [None, None, Some(("RightHand.Ring.2 Stretched", -45., 45.))] },
	Axes { pre: [0., 0., 0.3133775, -0.9496287], post: [0., 0., 0., 1.], sign: [1., 1., 1.], muscles: [None, None, Some(("RightHand.Ring.3 Stretched", -45., 45.))] },
	Axes { pre: [0., -0.0764021, 0.286508, -0.9550267], post: [0., 0., 0., 1.], sign: [1., 1., 1.], muscles: [None, Some(("RightHand.Little.Spread", -20., 20.)), Some(("RightHand.Little.1 Stretched", -50., 50.))] },
	Axes { pre: [0., 0., 0.3133775, -0.9496287], post: [0., 0., 0., 1.], sign: [1., 1., 1.], muscles: [None, None, Some(("RightHand.Little.2 Stretched", -45., 45.))] },
	Axes { pre: [0., 0., 0.3133775, -0.9496287], post: [0., 0., 0., 1.], sign: [1., 1., 1.], muscles: [None, None, Some(("RightHand.Little.3 Stretched", -45., 45.))] },
];
