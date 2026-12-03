use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Packet<T> {
    Message(T),
    End,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Delivery<T> {
    pub messages: Vec<T>,
    pub ended: bool,
}

#[derive(Debug)]
pub struct OrderedDelivery<T> {
    next_index: u64,
    waiting: BTreeMap<u64, Packet<T>>,
    ended: bool,
}

impl<T> Default for OrderedDelivery<T> {
    fn default() -> Self {
        Self {
            next_index: 0,
            waiting: BTreeMap::new(),
            ended: false,
        }
    }
}

impl<T> OrderedDelivery<T> {
    pub fn accept(&mut self, index: u64, packet: Packet<T>) -> Delivery<T> {
        if !self.ended && index >= self.next_index {
            self.waiting.insert(index, packet);
        }
        self.drain()
    }

    fn drain(&mut self) -> Delivery<T> {
        let mut messages = Vec::new();
        while !self.ended {
            let Some(packet) = self.waiting.remove(&self.next_index) else {
                break;
            };
            self.next_index += 1;
            match packet {
                Packet::Message(message) => messages.push(message),
                Packet::End => {
                    self.ended = true;
                    self.waiting.clear();
                }
            }
        }
        Delivery {
            messages,
            ended: self.ended,
        }
    }

    pub fn has_gap(&self) -> bool {
        !self.ended
            && self
                .waiting
                .keys()
                .next()
                .is_some_and(|index| *index > self.next_index)
    }

    pub fn skip_gap(&mut self) -> Delivery<T> {
        if self.ended || !self.has_gap() {
            return Delivery {
                messages: Vec::new(),
                ended: self.ended,
            };
        }
        let mut messages = Vec::new();
        let mut ended = false;
        let mut last = self.next_index;
        for (index, packet) in std::mem::take(&mut self.waiting) {
            last = index;
            match packet {
                Packet::Message(message) => messages.push(message),
                Packet::End => ended = true,
            }
        }
        self.next_index = last.saturating_add(1);
        self.ended = ended;
        Delivery { messages, ended }
    }

    pub fn flush_past_gaps(&mut self) -> Delivery<T> {
        let messages = if self.ended {
            Vec::new()
        } else {
            std::mem::take(&mut self.waiting)
                .into_values()
                .filter_map(|packet| match packet {
                    Packet::Message(message) => Some(message),
                    Packet::End => None,
                })
                .collect()
        };
        self.ended = true;
        Delivery {
            messages,
            ended: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{OrderedDelivery, Packet};

    #[test]
    fn a_missing_packet_can_be_skipped_without_ending_the_stream() {
        let mut order: OrderedDelivery<&str> = OrderedDelivery::default();
        assert_eq!(order.accept(0, Packet::Message("a")).messages, ["a"]);
        let waiting = order.accept(2, Packet::Message("c"));
        assert_eq!(waiting.messages, Vec::<&str>::new());
        assert!(order.has_gap());
        let skipped = order.skip_gap();
        assert_eq!(skipped.messages, ["c"]);
        assert!(!skipped.ended);
        assert!(!order.has_gap());
        assert_eq!(order.accept(3, Packet::Message("d")).messages, ["d"]);
    }

    #[test]
    fn one_timeout_recovers_every_waiting_packet_after_several_gaps() {
        let mut order: OrderedDelivery<&str> = OrderedDelivery::default();
        order.accept(0, Packet::Message("a"));
        order.accept(2, Packet::Message("c"));
        order.accept(4, Packet::Message("e"));
        let skipped = order.skip_gap();
        assert_eq!(skipped.messages, ["c", "e"]);
        assert!(!skipped.ended);
        assert!(!order.has_gap());
        assert_eq!(order.accept(5, Packet::Message("f")).messages, ["f"]);
    }

    #[test]
    fn skipping_to_the_end_packet_finishes_the_stream() {
        let mut order: OrderedDelivery<&str> = OrderedDelivery::default();
        order.accept(1, Packet::End);
        assert!(order.has_gap());
        let skipped = order.skip_gap();
        assert!(skipped.ended);
        assert!(!order.has_gap());
    }

    #[test]
    fn skipping_without_a_gap_does_nothing() {
        let mut order: OrderedDelivery<&str> = OrderedDelivery::default();
        order.accept(0, Packet::Message("a"));
        let skipped = order.skip_gap();
        assert_eq!(skipped.messages, Vec::<&str>::new());
        assert!(!skipped.ended);
    }
}
