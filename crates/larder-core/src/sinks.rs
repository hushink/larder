//! Ready-made [`EventSink`] adapters for bridging engine events to a UI.

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::engine::{Event, EventSink};

/// Sends events over an unbounded tokio channel without blocking the engine.
pub struct ChannelSink {
    sender: UnboundedSender<Event>,
}

impl ChannelSink {
    /// Creates a sink and the receiver the UI should drain.
    pub fn new() -> (Self, UnboundedReceiver<Event>) {
        let (sender, receiver) = unbounded_channel();
        (Self { sender }, receiver)
    }
}

impl EventSink for ChannelSink {
    fn emit(&self, event: Event) {
        let _ = self.sender.send(event);
    }
}

/// Sends events over a standard unbounded channel for blocking hosts.
pub struct BlockingChannelSink {
    sender: std::sync::mpsc::Sender<Event>,
}

impl BlockingChannelSink {
    /// Creates a sink and the receiver the UI should drain.
    pub fn new() -> (Self, std::sync::mpsc::Receiver<Event>) {
        let (sender, receiver) = std::sync::mpsc::channel();
        (Self { sender }, receiver)
    }
}

impl EventSink for BlockingChannelSink {
    fn emit(&self, event: Event) {
        let _ = self.sender.send(event);
    }
}

/// Invokes a callback for every event.
///
/// The callback runs on the engine's thread and must return quickly.
pub struct CallbackSink<F> {
    callback: F,
}

impl<F> CallbackSink<F>
where
    F: Fn(Event) + Send + Sync,
{
    pub fn new(callback: F) -> Self {
        Self { callback }
    }
}

impl<F> EventSink for CallbackSink<F>
where
    F: Fn(Event) + Send + Sync,
{
    fn emit(&self, event: Event) {
        (self.callback)(event);
    }
}
