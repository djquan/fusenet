//! The modes of the SABnzbd API that act on the process itself: its stop. A restart is the same
//! stop with the exit code that asks a supervisor to start the process again.

use super::api::Call;
use super::sab::{SabAnswer, Stop};

/// `shutdown`, `restart` and `restart_repair`: asks for the stop and answers. The stop begins
/// with the loop that accepts connections, which lets this request's answer finish on the wire
/// before it closes the connection, so the client reads `{"status":true}` to its end.
///
/// One stop is made whoever asks, and the first ask decides how it ends. A request that comes
/// while the stop is under way is answered the same, and changes nothing.
pub(super) fn stop(call: &Call<'_>, stop: Stop) -> SabAnswer {
    if call.app.startup().stop.ask(stop.stopped()) {
        tracing::info!("{}", stop.said());
    } else {
        tracing::info!("{}, and a stop is under way already", stop.said());
    }
    stop.answer()
}
