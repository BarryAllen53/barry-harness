use bh_types::ipc::StreamFrame;

pub type TimedFrame = (StreamFrame, u64);

#[derive(Debug, Default)]
pub struct FrameBatch {
    pending: Vec<TimedFrame>,
    flush_requested: bool,
}

impl FrameBatch {
    pub fn push(&mut self, frames: Vec<StreamFrame>, received_ms: u64) -> bool {
        if frames.is_empty() {
            return false;
        }
        self.pending
            .extend(frames.into_iter().map(|frame| (frame, received_ms)));
        let request = !self.flush_requested;
        self.flush_requested = true;
        request
    }

    pub fn take(&mut self) -> Vec<TimedFrame> {
        self.flush_requested = false;
        std::mem::take(&mut self.pending)
    }
}

#[cfg(test)]
mod tests {
    use bh_types::ipc::{CloseReason, StreamFrame, UiEvent};

    use super::FrameBatch;

    fn text(value: &str) -> StreamFrame {
        StreamFrame::Batch {
            events: vec![UiEvent::TextDelta {
                index: 0,
                text: value.to_owned(),
            }],
        }
    }

    fn closed() -> StreamFrame {
        StreamFrame::Closed {
            reason: CloseReason::Cancelled,
        }
    }

    fn stamped(frames: Vec<StreamFrame>, received_ms: u64) -> Vec<super::TimedFrame> {
        frames
            .into_iter()
            .map(|frame| (frame, received_ms))
            .collect()
    }

    #[test]
    fn only_the_first_push_requests_a_flush() {
        let mut batch = FrameBatch::default();
        assert!(batch.push(vec![text("a")], 1));
        assert!(!batch.push(vec![text("b")], 2));
        assert!(!batch.push(vec![closed()], 3));
    }

    #[test]
    fn frames_come_out_in_arrival_order_with_the_close_last() {
        let mut batch = FrameBatch::default();
        batch.push(vec![text("a"), text("b")], 1);
        batch.push(vec![text("c")], 1);
        batch.push(vec![closed()], 1);
        assert_eq!(
            batch.take(),
            stamped(vec![text("a"), text("b"), text("c"), closed()], 1)
        );
    }

    #[test]
    fn each_frame_keeps_the_time_it_was_received() {
        let mut batch = FrameBatch::default();
        batch.push(vec![text("a"), text("b")], 100);
        batch.push(vec![text("c")], 450);
        batch.push(vec![closed()], 900);
        assert_eq!(
            batch.take(),
            [
                (text("a"), 100),
                (text("b"), 100),
                (text("c"), 450),
                (closed(), 900)
            ]
        );
    }

    #[test]
    fn taking_empties_the_batch_and_allows_the_next_flush_request() {
        let mut batch = FrameBatch::default();
        batch.push(vec![text("a")], 1);
        assert_eq!(batch.take().len(), 1);
        assert_eq!(batch.take(), []);
        assert!(batch.push(vec![text("b")], 2));
        assert_eq!(batch.take(), [(text("b"), 2)]);
    }

    #[test]
    fn an_empty_push_changes_nothing() {
        let mut batch = FrameBatch::default();
        assert!(!batch.push(Vec::new(), 1));
        assert!(batch.push(vec![text("a")], 1));
    }
}
