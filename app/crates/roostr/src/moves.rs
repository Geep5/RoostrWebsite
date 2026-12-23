//! What older versions kept elsewhere, moved once to where it is now.

use roostr_core::moves::Moves;
use roostr_core::State;

/// Moves it as soon as what it belongs to has loaded.
pub(crate) fn register(s: &mut State) {
    s.on_poll(|s| {
        let mut moves = std::mem::take(s.slot::<Moves>());
        moves.step(s);
        s.put(moves);
        false
    });
}
