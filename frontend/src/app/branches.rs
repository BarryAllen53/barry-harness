use crate::{components::conversation::Entry, ipc::RewindPoint};

const PROMPT_CHARS: usize = 160;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spot {
    id: u64,
    sent: bool,
    text: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Branch {
    pub index: Option<usize>,
    pub text: Option<String>,
}

pub fn spots(entries: &[Entry]) -> Vec<Spot> {
    entries
        .iter()
        .enumerate()
        .map(|(position, entry)| match entry {
            Entry::User { id, text, .. } => Spot {
                id: *id,
                sent: true,
                text: Some(text.clone()),
            },
            Entry::Assistant { id, .. } => Spot {
                id: *id,
                sent: false,
                text: None,
            },
            Entry::Notice { id, .. } => Spot {
                id: *id,
                sent: matches!(entries.get(position + 1), Some(Entry::Assistant { .. })),
                text: None,
            },
        })
        .collect()
}

fn matches(text: &str, point: &RewindPoint) -> bool {
    text.chars().take(PROMPT_CHARS).eq(point.prompt.chars())
}

fn point(spots: &[Spot], points: &[RewindPoint], position: usize) -> Option<usize> {
    let sent: Vec<usize> = (0..spots.len()).filter(|at| spots[*at].sent).collect();
    if sent.len() == points.len() {
        let order = sent.iter().position(|at| *at == position)?;
        return Some(points[order].index);
    }
    let text = spots[position].text.as_ref()?;
    let same = |spot: &Spot| spot.text.as_ref() == Some(text);
    let shown = spots.iter().filter(|spot| same(spot)).count();
    let saved: Vec<usize> = points
        .iter()
        .filter(|point| matches(text, point))
        .map(|point| point.index)
        .collect();
    if shown != saved.len() {
        return None;
    }
    let order = spots[..position].iter().filter(|spot| same(spot)).count();
    saved.get(order).copied()
}

pub fn find(spots: &[Spot], points: &[RewindPoint], entry: u64, after: bool) -> Option<Branch> {
    let position = spots.iter().position(|spot| spot.id == entry)?;
    if !after {
        return Some(Branch {
            index: Some(point(spots, points, position)?),
            text: spots[position].text.clone(),
        });
    }
    let next = (position + 1..spots.len()).find(|at| spots[*at].sent);
    Some(Branch {
        index: match next {
            Some(next) => Some(point(spots, points, next)?),
            None => None,
        },
        text: None,
    })
}

#[cfg(test)]
mod tests {
    use super::{Branch, Spot, find};
    use crate::ipc::RewindPoint;

    fn user(id: u64, text: &str) -> Spot {
        Spot {
            id,
            sent: true,
            text: Some(text.to_owned()),
        }
    }

    fn other(id: u64, sent: bool) -> Spot {
        Spot {
            id,
            sent,
            text: None,
        }
    }

    fn saved(list: &[(usize, &str)]) -> Vec<RewindPoint> {
        list.iter()
            .map(|(index, prompt)| RewindPoint {
                index: *index,
                prompt: (*prompt).to_owned(),
                files: 0,
            })
            .collect()
    }

    fn at(index: Option<usize>, text: Option<&str>) -> Branch {
        Branch {
            index,
            text: text.map(str::to_owned),
        }
    }

    #[test]
    fn messages_and_answers_point_at_the_saved_conversation() {
        let spots = [
            user(1, "go"),
            other(2, false),
            other(3, true),
            other(4, false),
            user(5, "go"),
            other(6, false),
        ];
        let points = saved(&[(0, "go"), (2, "resume"), (6, "go")]);
        assert_eq!(
            find(&spots, &points, 5, false),
            Some(at(Some(6), Some("go")))
        );
        assert_eq!(find(&spots, &points, 2, true), Some(at(Some(2), None)));
        assert_eq!(find(&spots, &points, 4, true), Some(at(Some(6), None)));
        assert_eq!(find(&spots, &points, 6, true), Some(at(None, None)));
        assert_eq!(find(&spots, &points, 9, true), None);
    }

    #[test]
    fn an_unexpected_saved_message_never_moves_the_branch() {
        let spots = [
            user(1, "one"),
            other(2, false),
            user(3, "two"),
            other(4, false),
        ];
        let points = saved(&[(0, "one"), (2, "steered"), (4, "two")]);
        assert_eq!(
            find(&spots, &points, 3, false),
            Some(at(Some(4), Some("two")))
        );
        assert_eq!(find(&spots, &points, 2, true), Some(at(Some(4), None)));
        let points = saved(&[(0, "one"), (2, "two"), (4, "two")]);
        assert_eq!(find(&spots, &points, 3, false), None);
    }
}
