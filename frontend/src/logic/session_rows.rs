use crate::{
    ipc::SessionSummary,
    logic::{
        clock::{day_number, group_label},
        prefs::SessionSort,
    },
};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Row {
    Heading(String),
    Session(String),
}

pub fn arrange(
    mut sessions: Vec<SessionSummary>,
    sort: SessionSort,
    now: i64,
    offset_minutes: i64,
) -> Vec<Row> {
    let moment = |session: &SessionSummary| match sort {
        SessionSort::Created => session.created_at,
        SessionSort::Recent | SessionSort::Name | SessionSort::Folder => session.updated_at,
    };
    match sort {
        SessionSort::Name => {
            sessions.sort_by_key(|session| (!session.pinned, session.title.to_lowercase()));
        }
        SessionSort::Folder => sessions.sort_by_key(|session| {
            (
                !session.pinned,
                session.folder.is_none(),
                session.folder.as_ref().map(|folder| folder.to_lowercase()),
                std::cmp::Reverse(session.updated_at),
            )
        }),
        SessionSort::Recent | SessionSort::Created => {
            sessions.sort_by_key(|session| (!session.pinned, std::cmp::Reverse(moment(session))));
        }
    }
    let today = day_number(now, offset_minutes);
    let mut rows = Vec::with_capacity(sessions.len() + 6);
    let mut shown = None;
    for session in sessions {
        let heading = if session.pinned {
            "Pinned".to_owned()
        } else if sort == SessionSort::Name {
            "A to Z".to_owned()
        } else if sort == SessionSort::Folder {
            session
                .folder
                .clone()
                .unwrap_or_else(|| "No folder".to_owned())
        } else {
            group_label(today, day_number(moment(&session), offset_minutes)).to_owned()
        };
        if shown.as_ref() != Some(&heading) {
            shown = Some(heading.clone());
            rows.push(Row::Heading(heading));
        }
        rows.push(Row::Session(session.id));
    }
    rows
}

pub fn matches(session: &SessionSummary, needle: &str) -> bool {
    if let Some(tag) = needle.strip_prefix('#') {
        return session
            .tags
            .iter()
            .any(|known| known.to_lowercase().starts_with(tag));
    }
    session.title.to_lowercase().contains(needle)
        || session
            .folder
            .iter()
            .chain(&session.tags)
            .any(|label| label.to_lowercase().contains(needle))
}

pub fn neighbour(rows: &[Row], current: Option<&str>, forward: bool) -> Option<String> {
    let ids: Vec<&String> = rows
        .iter()
        .filter_map(|row| match row {
            Row::Session(id) => Some(id),
            Row::Heading(_) => None,
        })
        .collect();
    let position = ids.iter().position(|id| Some(id.as_str()) == current);
    let next = match position {
        None => 0,
        Some(position) if forward => position + 1,
        Some(position) => position.checked_sub(1)?,
    };
    ids.get(next).map(|id| (*id).clone())
}

#[cfg(test)]
mod tests {
    use super::{Row, arrange, matches, neighbour};
    use crate::{ipc::SessionSummary, logic::prefs::SessionSort};

    const DAY: i64 = 86_400;

    fn session(id: &str, title: &str, updated_at: i64, pinned: bool) -> SessionSummary {
        SessionSummary {
            id: id.to_owned(),
            title: title.to_owned(),
            project: None,
            updated_at,
            created_at: 100 * DAY - updated_at,
            message_count: 0,
            user_messages: 0,
            assistant_messages: 0,
            pinned,
            archived: false,
            folder: None,
            tags: Vec::new(),
        }
    }

    fn sample() -> Vec<SessionSummary> {
        vec![
            session("old", "Beta", 10 * DAY, false),
            session("pin", "Zeta", 5 * DAY, true),
            session("new", "alpha", 99 * DAY + 5, false),
        ]
    }

    fn heading(label: &str) -> Row {
        Row::Heading(label.to_owned())
    }

    fn row(id: &str) -> Row {
        Row::Session(id.to_owned())
    }

    #[test]
    fn pinned_conversations_come_first_and_the_rest_by_date() {
        assert_eq!(
            arrange(sample(), SessionSort::Recent, 99 * DAY + 10, 0),
            [
                heading("Pinned"),
                row("pin"),
                heading("Today"),
                row("new"),
                heading("Older"),
                row("old"),
            ]
        );
    }

    #[test]
    fn folders_group_the_list_and_labels_are_searched() {
        let mut list = sample();
        list[0].folder = Some("Work".to_owned());
        list[0].tags = vec!["Urgent".to_owned()];
        assert_eq!(
            arrange(list.clone(), SessionSort::Folder, 99 * DAY, 0),
            [
                heading("Pinned"),
                row("pin"),
                heading("Work"),
                row("old"),
                heading("No folder"),
                row("new"),
            ]
        );
        assert!(matches(&list[0], "#urg") && matches(&list[0], "work"));
        assert!(!matches(&list[0], "#work") && !matches(&list[1], "#urg"));
        assert!(matches(&list[1], "zet"));
    }

    #[test]
    fn names_and_creation_dates_can_order_the_list() {
        assert_eq!(
            arrange(sample(), SessionSort::Name, 99 * DAY, 0)[2..],
            [heading("A to Z"), row("new"), row("old")]
        );
        let created = arrange(sample(), SessionSort::Created, 99 * DAY, 0);
        assert_eq!(created[3], row("old"));
    }

    #[test]
    fn moving_between_conversations_skips_headings_and_stops_at_the_ends() {
        let rows = arrange(sample(), SessionSort::Recent, 99 * DAY + 10, 0);
        assert_eq!(neighbour(&rows, Some("pin"), true).as_deref(), Some("new"));
        assert_eq!(neighbour(&rows, Some("new"), false).as_deref(), Some("pin"));
        assert_eq!(neighbour(&rows, Some("pin"), false), None);
        assert_eq!(neighbour(&rows, Some("old"), true), None);
        assert_eq!(neighbour(&rows, None, true).as_deref(), Some("pin"));
    }
}
