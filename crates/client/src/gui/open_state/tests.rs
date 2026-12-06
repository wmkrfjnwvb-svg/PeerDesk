use peerdesk_core::proto::Purpose;

use super::*;

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

fn sessions(list: &[(&str, Purpose)]) -> Vec<(String, Purpose)> {
    list.iter().map(|(t, p)| ((*t).to_owned(), *p)).collect()
}

#[test]
fn nothing_is_open_when_there_are_no_windows() {
    let snap = Snapshot::default();
    assert_eq!(snap.of("A"), OpenState::default());
}

#[test]
fn each_function_is_open_only_for_the_device_that_uses_it() {
    let snap = Snapshot::new(
        sessions(&[
            ("A", Purpose::PICTURE),
            // 只开终端、只开文件的会话没有画面窗口，不算“远程控制开着”
            ("B", Purpose::TERMINAL),
            ("C", Purpose::FILES),
        ]),
        true,
        names(&["B"]),
        names(&["C"]),
    );
    assert_eq!(
        snap.of("A"),
        OpenState {
            remote: true,
            files: false,
            terminal: false
        }
    );
    assert_eq!(
        snap.of("B"),
        OpenState {
            remote: false,
            files: true,
            terminal: false
        }
    );
    assert_eq!(
        snap.of("C"),
        OpenState {
            remote: false,
            files: false,
            terminal: true
        }
    );
    assert_eq!(snap.of("D"), OpenState::default());
}

#[test]
fn a_closed_files_window_is_not_open_even_when_a_transfer_still_uses_the_device() {
    let snap = Snapshot::new(vec![], false, names(&["A"]), vec![]);
    assert!(!snap.of("A").files);
}

#[test]
fn closing_the_window_returns_the_button_to_normal() {
    let open = Snapshot::new(sessions(&[("A", Purpose::PICTURE)]), false, vec![], vec![]);
    assert!(open.of("A").remote);
    let closed = Snapshot::new(vec![], false, vec![], vec![]);
    assert!(!closed.of("A").remote);
}

#[test]
fn is_open_matches_the_intent() {
    let st = OpenState {
        remote: true,
        files: false,
        terminal: true,
    };
    assert!(st.is_open(Intent::Remote));
    assert!(!st.is_open(Intent::Files));
    assert!(st.is_open(Intent::Terminal));
}

#[test]
fn clicking_an_open_function_focuses_and_a_closed_one_opens() {
    let st = OpenState {
        remote: false,
        files: true,
        terminal: false,
    };
    assert_eq!(on_click(st, Intent::Files), Click::Focus(Intent::Files));
    assert_eq!(on_click(st, Intent::Remote), Click::Open(Intent::Remote));
    assert_eq!(
        on_click(st, Intent::Terminal),
        Click::Open(Intent::Terminal)
    );
}

#[test]
fn focus_goes_to_the_newest_picture_window_of_that_device() {
    let snap = Snapshot::new(
        sessions(&[
            ("A", Purpose::PICTURE),
            ("B", Purpose::PICTURE),
            ("A", Purpose::FILES),
            ("A", Purpose::PICTURE),
        ]),
        false,
        vec![],
        vec![],
    );
    assert_eq!(snap.newest_picture("A"), Some(3));
    assert_eq!(snap.newest_picture("B"), Some(1));
    assert_eq!(snap.newest_picture("C"), None);
    assert_eq!(
        focus_target(Intent::Remote, "A", &snap),
        Some(Target::Picture(3))
    );
    assert_eq!(focus_target(Intent::Remote, "C", &snap), None);
    assert_eq!(focus_target(Intent::Files, "A", &snap), Some(Target::Files));
    assert_eq!(
        focus_target(Intent::Terminal, "A", &snap),
        Some(Target::Terminal)
    );
}

#[test]
fn a_minimized_window_is_restored_before_it_is_focused() {
    assert_eq!(focus_commands(false), vec![ViewportCommand::Focus]);
    assert_eq!(
        focus_commands(true),
        vec![ViewportCommand::Minimized(false), ViewportCommand::Focus]
    );
    let id = ViewportId::from_hash_of("x");
    assert_eq!(
        focus_for(id, true),
        vec![
            (id, ViewportCommand::Minimized(false)),
            (id, ViewportCommand::Focus)
        ]
    );
}
