//! The greet-and-echo socket piece: say hello on each connection, log each echo.
use beet::prelude::sockets::Message;
use beet::prelude::sockets::*;
use beet::prelude::*;

/// Sends `greeting` each time its entity's [`Socket`] connects and logs every
/// text message the server sends back, so an echo server proves the round
/// trip. Rides a socket entity, ie a [`PersistentSocket`] which redials:
///
/// ```xml
/// <span {(PersistentSocket{url: "ws://192.168.86.221:8339"}, GreetEcho)}/>
/// ```
#[derive(Debug, Clone, Component, Reflect)]
#[reflect(Component, Default)]
pub struct GreetEcho {
	/// The text sent on each connection.
	pub greeting: SmolStr,
}

impl Default for GreetEcho {
	fn default() -> Self {
		Self {
			greeting: "gday from esp32".into(),
		}
	}
}

impl GreetEcho {
	/// Greets each connection of a [`GreetEcho`] socket.
	pub fn greet(
		ev: On<SocketReady>,
		greeters: Query<&GreetEcho>,
		mut commands: Commands,
	) {
		let Ok(greeter) = greeters.get(ev.target()) else {
			return;
		};
		info!("socket ready, sending `{}`", greeter.greeting);
		commands.entity(ev.target()).trigger_target(MessageSend(
			Message::text(greeter.greeting.as_str()),
		));
	}

	/// Logs each message a [`GreetEcho`] socket receives.
	pub fn log_echo(ev: On<MessageRecv>, greeters: Query<(), With<GreetEcho>>) {
		if !greeters.contains(ev.target()) {
			return;
		}
		match ev.event().inner() {
			Message::Text(text) => info!("echo received: {}", text),
			Message::Close(_) => info!("socket closed"),
			other => info!("recv: {:?}", other),
		}
	}
}
