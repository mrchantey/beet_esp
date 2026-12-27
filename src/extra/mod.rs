//! One-off capabilities a pushed scene composes, each a registered reflectable
//! piece only an example or a single body uses. Nothing here runs until a scene
//! carries it; [`ExtraPlugin`] registers whichever pieces the build's features
//! allow.

// The perceive-act body: the `<AgentSocket>` transport and the `whoami` and
// `drive` routes turning the Alvik into the v3 socket body client.
#[cfg(all(feature = "alvik", feature = "sockets"))]
pub mod perceive_act_body;
// A store's blobs over HTTP and a boot counter, for the flash store example.
#[cfg(all(feature = "flash_store", feature = "router"))]
pub mod stored_files;
// The visit counter the net examples serve.
#[cfg(feature = "router")]
pub mod visits;
// The greet-and-echo piece the socket example rides.
#[cfg(feature = "sockets")]
pub mod greet_echo;

use beet::prelude::*;

/// Registers every extra piece the build's features allow.
pub struct ExtraPlugin;

impl Plugin for ExtraPlugin {
	#[allow(unused_variables)]
	fn build(&self, app: &mut App) {
		#[cfg(feature = "router")]
		app.register_type::<visits::Visits>()
			.register_type::<visits::CountVisit>();
		#[cfg(all(feature = "flash_store", feature = "router"))]
		app.register_type::<stored_files::StoredFiles>()
			.register_type::<stored_files::CountBoot>();
		#[cfg(feature = "sockets")]
		app.register_type::<greet_echo::GreetEcho>()
			.add_observer(greet_echo::GreetEcho::greet)
			.add_observer(greet_echo::GreetEcho::log_echo);
		#[cfg(all(feature = "alvik", feature = "sockets"))]
		app.add_plugins(perceive_act_body::PerceiveActBodyPlugin);
	}
}

pub mod prelude {
	pub use super::ExtraPlugin;
	#[cfg(feature = "sockets")]
	pub use super::greet_echo::*;
	#[cfg(all(feature = "alvik", feature = "sockets"))]
	pub use super::perceive_act_body::*;
	#[cfg(all(feature = "flash_store", feature = "router"))]
	pub use super::stored_files::*;
	#[cfg(feature = "router")]
	pub use super::visits::*;
}
