//! A browser that has just opened compiles nothing until its page is on show, and a long list
//! goes to the engine one part at a time.

use super::*;

/// A list of more blocks than one part holds, with an exception every part must repeat.
fn long_list() -> Vec<u8> {
    let mut text = String::from("[Adblock Plus 2.0]\n@@||ads0.example/ok\n");
    for n in 0..lists::PART_RULES + 10 {
        text.push_str(&format!("||ads{n}.example^\n"));
    }
    text.into_bytes()
}

fn compiled(calls: &[String]) -> Vec<String> {
    calls
        .iter()
        .filter_map(|c| c.strip_prefix("compile "))
        .map(|c| c.split(' ').next().unwrap_or_default().to_owned())
        .collect()
}

#[test]
fn a_held_worker_compiles_once_the_page_is_shown_and_one_part_at_a_time() {
    let body = long_list();
    let fake = Fake::answering(&reply("200 OK", "", &body));
    let (w, f) = worker("paced", fake.clone(), 1_791_000_000);
    let mut w = w.until_page_shown();
    let hash = lists::source_hash(&body);
    let part = |n: usize| format!("easylist-{hash}-{n}");

    w.handle(Cmd::Start);
    assert!(f.engine.take().is_empty(), "nothing before the page");
    assert!(fake.seen.lock().unwrap().is_empty(), "no fetch either");

    w.handle(Cmd::PageShown);
    assert_eq!(fake.seen.lock().unwrap().len(), 1, "the start's fetch");
    assert_eq!(compiled(&f.engine.take()), [part(0)]);
    assert_eq!(state(&f), ListState::Compiling);
    // Another page: nothing more goes while part 0 is in flight.
    w.handle(Cmd::PageShown);
    assert!(f.engine.take().is_empty());

    w.handle(Cmd::ListResult {
        id: part(0),
        status: ListStatus::Ready,
    });
    assert_eq!(compiled(&f.engine.take()), [part(1)]);
    assert_eq!(state(&f), ListState::Compiling, "one part is not the list");

    w.handle(Cmd::ListResult {
        id: part(1),
        status: ListStatus::Ready,
    });
    assert!(f.engine.take().is_empty());
    assert_eq!(state(&f), ListState::Ready);
    let meta = Meta::parse(&fs::read_to_string(f.dir.join("easylist.meta")).unwrap());
    assert_eq!(meta.parts, [part(0), part(1)]);
    let _ = fs::remove_dir_all(&f.dir);
}

#[test]
fn a_refused_part_drops_the_rest_of_its_list() {
    let body = long_list();
    let fake = Fake::answering(&reply("200 OK", "", &body));
    let (mut w, f) = worker("paced-refused", fake, 1_791_000_000);
    let hash = lists::source_hash(&body);

    w.handle(Cmd::Start);
    assert_eq!(compiled(&f.engine.take()), [format!("easylist-{hash}-0")]);
    w.handle(Cmd::ListResult {
        id: format!("easylist-{hash}-0"),
        status: ListStatus::CompileFailed,
    });
    assert!(
        compiled(&f.engine.take()).is_empty(),
        "part 1 of a refused list is never compiled"
    );
    assert!(matches!(state(&f), ListState::Failed(_)));
    let _ = fs::remove_dir_all(&f.dir);
}

#[test]
fn a_held_worker_starts_anyway_when_the_first_page_never_finishes() {
    use super::super::queue::HOLD_MAX;
    use std::time::{Duration, Instant};
    let (w, f) = worker(
        "paced-timeout",
        Fake::failing(6, "no network"),
        1_791_000_000,
    );
    let mut w = w.until_page_shown();
    let (commands, inbox) = channel();
    let long_ago = Instant::now().checked_sub(HOLD_MAX + Duration::from_secs(1));
    // A command that is there is taken first.
    commands.send(Cmd::UpdateNow).unwrap();
    assert_eq!(w.next_command(&inbox, long_ago), Some(Cmd::UpdateNow));
    // Nothing came and the hold is over: the page counts as shown.
    let shown = w.next_command(&inbox, long_ago);
    assert_eq!(shown, Some(Cmd::PageShown));
    w.handle(Cmd::PageShown);
    // Released: no deadline any more, and a closed inbox ends the worker.
    drop(commands);
    assert_eq!(w.next_command(&inbox, long_ago), None);
    let _ = fs::remove_dir_all(&f.dir);
}

#[test]
fn a_list_switched_while_held_is_fetched_once_the_page_is_shown() {
    let body = long_list();
    let fake = Fake::answering(&reply("200 OK", "", &body));
    let (w, f) = worker("paced-switched", fake.clone(), 1_791_000_000);
    let mut w = w.until_page_shown();
    w.handle(Cmd::Start);
    w.handle(Cmd::ListsChanged);
    assert!(
        fake.seen.lock().unwrap().is_empty(),
        "no fetch before the page"
    );
    w.handle(Cmd::PageShown);
    assert_eq!(fake.seen.lock().unwrap().len(), 1);
    assert_eq!(compiled(&f.engine.take()).len(), 1);
    let _ = fs::remove_dir_all(&f.dir);
}

#[test]
fn going_back_to_the_stored_list_gives_up_the_version_being_tried() {
    let (mut w, f, body, old) = ready_worker("paced-abandon", 1_791_000_000);
    let mut newer = body.clone();
    for n in 0..lists::PART_RULES + 10 {
        newer.extend_from_slice(format!("||ads{n}.example^\n").as_bytes());
    }
    let hash = lists::source_hash(&newer);
    let part = |n: usize| format!("easylist-{hash}-{n}");
    w.runner = Fake::answering(&reply("200 OK", "", &newer));
    w.handle(Cmd::UpdateNow);
    assert_eq!(compiled(&f.engine.take()), [part(0)]);

    // The switch turned on again (`ListsChanged`): the version on disk is loaded again.
    w.handle(Cmd::ListsChanged);
    let calls = f.engine.take();
    assert!(calls.contains(&format!("forget {}", part(0))), "{calls:?}");
    assert!(calls.contains(&format!("forget {}", part(1))), "{calls:?}");
    assert!(calls.contains(&format!("load {old}")), "{calls:?}");
    // webd never answers for a part forgotten while it compiled; the old part loads.
    w.handle(Cmd::ListResult {
        id: old,
        status: ListStatus::Ready,
    });
    assert!(
        compiled(&f.engine.take()).is_empty(),
        "part 1 of the given-up version is never compiled"
    );
    assert_eq!(state(&f), ListState::Ready);
    let _ = fs::remove_dir_all(&f.dir);
}

/// A version of [`list_text`] longer than one part.
fn longer(body: &[u8]) -> Vec<u8> {
    let mut newer = body.to_vec();
    for n in 0..lists::PART_RULES + 10 {
        newer.extend_from_slice(
            format!(
                "||ads{n}.example^
"
            )
            .as_bytes(),
        );
    }
    newer
}

#[test]
fn switching_a_list_off_during_a_trial_forgets_what_the_trial_compiled() {
    let (mut w, f, body, old) = ready_worker("paced-off", 1_791_000_000);
    let newer = longer(&body);
    let part = |n: usize| format!("easylist-{}-{n}", lists::source_hash(&newer));
    w.runner = Fake::answering(&reply("200 OK", "", &newer));
    w.handle(Cmd::UpdateNow);
    assert_eq!(compiled(&f.engine.take()), [part(0)]);
    f.blocker.set_list_enabled("easylist", false);
    w.handle(Cmd::ListsChanged);
    let calls = f.engine.take();
    for id in [part(0), part(1), old] {
        assert!(calls.contains(&format!("forget {id}")), "{id}: {calls:?}");
    }
    assert!(compiled(&calls).is_empty());
    let _ = fs::remove_dir_all(&f.dir);
}

#[test]
fn a_list_already_compiling_is_not_started_over() {
    // A first run compiles a two-part list and stores it.
    let body = long_list();
    let fake = Fake::answering(&reply("200 OK", "", &body));
    let (mut w, f) = worker("paced-again", fake, 1_791_000_000);
    let part = |n: usize| format!("easylist-{}-{n}", lists::source_hash(&body));
    w.handle(Cmd::Start);
    for n in 0..2 {
        w.handle(Cmd::ListResult {
            id: part(n),
            status: ListStatus::Ready,
        });
    }
    assert_eq!(state(&f), ListState::Ready);

    // A later run: the store lost the parts, so the list on disk compiles again (no trial).
    let (mut w, f) = worker_in(f.dir, Fake::failing(6, "offline"), 1_791_000_100);
    w.handle(Cmd::Start);
    f.engine.take();
    w.handle(Cmd::ListResult {
        id: part(0),
        status: ListStatus::NotStored,
    });
    assert_eq!(compiled(&f.engine.take()), [part(0)]);
    // Another list's switch: the same version is not loaded and started over.
    w.handle(Cmd::ListsChanged);
    assert!(f.engine.take().is_empty());
    w.handle(Cmd::ListResult {
        id: part(0),
        status: ListStatus::Ready,
    });
    assert_eq!(compiled(&f.engine.take()), [part(1)]);
    let _ = fs::remove_dir_all(&f.dir);
}
