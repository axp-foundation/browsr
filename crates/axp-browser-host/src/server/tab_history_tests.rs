use super::*;

fn urls(store: &TabHistoryStore) -> Vec<&str> {
    let entries = &store.stacks[&1].entries;
    entries.iter().map(|entry| entry.url.as_str()).collect()
}

fn opened(url: &str) -> TabHistoryStore {
    let mut store = TabHistoryStore::default();
    store.init_tab(1, url.to_owned());
    store
}

fn push(store: &mut TabHistoryStore, url: &str) -> HistoryState {
    store.commit(1, HistoryLoad::Push, url.to_owned())
}

fn pushed(key: u32, url: &str) -> WireHistoryStep {
    WireHistoryStep::Push {
        url: url.to_owned(),
        key,
        state: Some(format!("{key}")),
    }
}

fn select(key: u32) -> WireHistoryStep {
    WireHistoryStep::Select {
        key,
        restore_scroll: true,
    }
}

#[test]
fn a_new_page_removes_the_entries_ahead() {
    let mut store = opened("https://a.test/");
    assert_eq!(store.active_tab_id(), Some(1));
    assert_eq!((store.target(1, -1), store.target(1, 1)), (None, None));

    push(&mut store, "https://b.test/");
    push(&mut store, "https://c.test/");
    let back = store.target(1, -1).expect("entry before");
    assert_eq!((back.index, back.own_key), (1, None));
    let state = store.commit(1, HistoryLoad::Entry(1), back.url);
    assert!(state.can_go_back && state.can_go_forward);

    let state = push(&mut store, "https://d.test/");
    assert!(state.can_go_back && !state.can_go_forward);
    assert_eq!(
        urls(&store),
        ["https://a.test/", "https://b.test/", "https://d.test/"]
    );
}

#[test]
fn the_history_drops_its_oldest_entries() {
    let mut store = opened("https://example.test/0");
    for i in 1..=(MAX_TAB_HISTORY + 5) {
        push(&mut store, &format!("https://example.test/{i}"));
    }
    let state = store.state(1);
    assert_eq!(state.len, MAX_TAB_HISTORY);
    assert_eq!(state.index, MAX_TAB_HISTORY - 1);
    assert_eq!(urls(&store).last(), Some(&"https://example.test/69"));
}

#[test]
fn closing_the_active_tab_activates_the_first_one() {
    let mut store = TabHistoryStore::default();
    for tab_id in [5, 2, 9] {
        store.init_tab(tab_id, "https://a.test/".to_owned());
    }
    assert_eq!(store.active_tab_id(), Some(9));
    store.remove_tab(9);
    assert_eq!(store.active_tab_id(), Some(2));
    store.remove_tab(5);
    store.remove_tab(2);
    assert_eq!(store.active_tab_id(), None);
}

#[test]
fn replacing_a_page_adds_no_entry() {
    let mut store = opened("https://a.test/start");
    let url = "https://a.test/replaced".to_owned();
    let state = store.commit(1, HistoryLoad::Replace, url);
    assert_eq!((state.len, state.index), (1, 0));
    assert_eq!(urls(&store), ["https://a.test/replaced"]);
}

#[test]
fn the_steps_of_a_page_become_entries_of_the_tab() {
    let mut store = opened("https://a.test/");
    let steps = vec![
        pushed(1, "https://a.test/one"),
        pushed(2, "https://a.test/two#part"),
        select(1),
    ];
    let applied = store.apply_steps(1, "https://a.test/", steps);
    assert_eq!(applied.url.as_deref(), Some("https://a.test/one"));
    assert!(applied.pushed);
    assert_eq!(store.target(1, -1).and_then(|t| t.own_key), Some(0));
    assert_eq!(store.target(1, 1).and_then(|t| t.own_key), Some(2));

    push(&mut store, "https://b.test/");
    assert_eq!(store.target(1, -1).and_then(|t| t.own_key), None);
    let context = store.context(1, HistoryLoad::Entry(1));
    assert_eq!((context.before, context.after, context.index), (0, 1, 1));
    let keys: Vec<u32> = context.entries.iter().map(|entry| entry.key).collect();
    assert_eq!(keys, [0, 1]);
    assert_eq!(context.entries[1].state.as_deref(), Some("1"));

    // The page is back, and its entries still belong together.
    store.commit(1, HistoryLoad::Entry(1), "https://a.test/one".to_owned());
    assert_eq!(store.target(1, -1).and_then(|t| t.own_key), Some(0));
}

#[test]
fn a_page_cannot_claim_the_address_of_another_site() {
    let mut store = opened("https://a.test/");
    let foreign = [
        "https://bank.test/",
        "http://a.test/",
        "https://user@a.test/",
        "javascript:alert(1)",
        "not an address",
    ];
    for url in foreign {
        let replace = WireHistoryStep::Replace {
            url: url.to_owned(),
            key: 0,
            state: None,
        };
        let applied = store.apply_steps(1, "https://a.test/", vec![pushed(1, url), replace]);
        assert_eq!(applied, AppliedSteps::default(), "{url}");
    }
    assert_eq!(urls(&store), ["https://a.test/"]);
}

#[test]
fn a_redirect_to_another_site_makes_a_new_document() {
    let mut store = opened("https://a.test/");
    store.apply_steps(1, "https://a.test/", vec![pushed(1, "https://a.test/one")]);
    store.commit(1, HistoryLoad::Entry(1), "https://login.test/".to_owned());
    assert_eq!(store.target(1, -1).and_then(|t| t.own_key), None);
}

#[test]
fn large_entries_stay_out_of_the_context() {
    let mut store = opened("https://a.test/");
    let steps = (1..=4)
        .map(|key| WireHistoryStep::Push {
            url: format!("https://a.test/{key}"),
            key,
            state: Some("x".repeat(MAX_ENTRY_STATE_BYTES - 100)),
        })
        .collect();
    store.apply_steps(1, "https://a.test/", steps);
    let context = store.context(1, HistoryLoad::Entry(4));
    let keys: Vec<u32> = context.entries.iter().map(|entry| entry.key).collect();
    assert_eq!((context.before, keys), (3, vec![3, 4]));
}

fn form(bytes: usize) -> Arc<WireNavigation> {
    let mut request = WireNavigation::get("https://a.test/sent");
    request.post = Some(axp_browser_ipc::WireFormPost {
        content_type: "text/plain".to_owned(),
        body: vec![0; bytes],
    });
    Arc::new(request)
}

fn has_form(store: &TabHistoryStore, delta: i32) -> bool {
    store.target(1, delta).expect("entry").form.is_some()
}

#[test]
fn a_form_belongs_to_the_address_that_answered_it() {
    let page = "https://a.test/sent";
    let mut store = opened(page);
    store.remember_form(1, form(4));
    assert!(has_form(&store, 0));

    store.apply_steps(1, page, vec![pushed(1, "https://a.test/sent#part")]);
    assert!(has_form(&store, 0) && has_form(&store, -1));
    store.apply_steps(1, page, vec![pushed(2, "https://a.test/other")]);
    assert!(!has_form(&store, 0) && has_form(&store, -1));

    // Pages use this step to stop a reload from sending the form again.
    let mut store = opened(page);
    store.remember_form(1, form(4));
    let same = WireHistoryStep::Replace {
        url: page.to_owned(),
        key: 0,
        state: None,
    };
    store.apply_steps(1, page, vec![same]);
    assert!(!has_form(&store, 0));
}

#[test]
fn a_plain_load_and_too_many_bytes_remove_a_form() {
    let mut store = opened("https://a.test/sent");
    store.remember_form(1, form(MAX_FORM_BYTES / 2));
    push(&mut store, "https://a.test/sent");
    store.remember_form(1, form(MAX_FORM_BYTES / 2));
    assert!(has_form(&store, 0) && has_form(&store, -1));
    push(&mut store, "https://a.test/sent");
    store.remember_form(1, form(1));
    assert!(has_form(&store, 0) && has_form(&store, -1) && !has_form(&store, -2));

    store.commit(1, HistoryLoad::Entry(2), "https://a.test/sent".to_owned());
    assert!(!has_form(&store, 0));
}

fn fail(store: &mut TabHistoryStore, load: HistoryLoad) {
    let failure = LoadFailure {
        kind: LoadErrorKind::Dns,
        url: "https://gone.test/".to_owned(),
        load,
        form: None,
    };
    assert!(store.set_failure(1, failure));
}

#[test]
fn a_failed_load_has_its_place_between_the_entries() {
    let mut store = opened("https://a.test/");
    push(&mut store, "https://b.test/");
    push(&mut store, "https://c.test/");
    store.commit(1, HistoryLoad::Entry(1), "https://b.test/".to_owned());

    // A new address stands after the page that shows, and nothing is ahead of it.
    fail(&mut store, HistoryLoad::Push);
    let state = store.state(1);
    assert_eq!((state.index, state.len), (2, 3));
    assert!(state.can_go_back && !state.can_go_forward);
    assert_eq!(store.target(1, -1).expect("page before").index, 1);
    assert_eq!(store.target(1, 1), None);
    assert_eq!(store.index(1), 1);
    assert!(store.clear_failure(1) && !store.clear_failure(1));
    assert!(store.state(1).can_go_forward);

    // An old entry that fails keeps its own neighbours.
    fail(&mut store, HistoryLoad::Entry(0));
    assert!(!store.state(1).can_go_back);
    assert_eq!(store.target(1, 1).expect("page after").index, 1);

    push(&mut store, "https://d.test/");
    assert!(store.failure(1).is_none());
    assert_eq!(
        urls(&store),
        ["https://a.test/", "https://b.test/", "https://d.test/"]
    );
}

#[test]
fn an_entry_keeps_its_scroll_position_for_the_next_load() {
    let mut store = opened("https://a.test/");
    let steps = vec![
        pushed(1, "https://a.test/b"),
        WireHistoryStep::ScrollMode {
            key: 1,
            manual: true,
        },
        WireHistoryStep::Scrolled {
            key: 0,
            to: (0, 700),
        },
        WireHistoryStep::Scrolled {
            key: 1,
            to: (5, 90),
        },
        // No entry has this name.
        WireHistoryStep::Scrolled { key: 9, to: (1, 1) },
    ];
    store.apply_steps(1, "https://a.test/", steps);
    let seen = |store: &TabHistoryStore, index: usize| {
        let context = store.context(1, HistoryLoad::Entry(index));
        let entries = context.entries.iter();
        entries
            .map(|entry| (entry.scroll, entry.manual_scroll))
            .collect::<Vec<_>>()
    };
    assert_eq!(seen(&store, 1), [((0, 700), false), ((5, 90), true)]);

    // A load that ends on another site has nothing to restore.
    store.commit(1, HistoryLoad::Entry(1), "https://c.test/".to_owned());
    assert_eq!(seen(&store, 1), [((0, 0), false)]);
    assert_eq!(seen(&store, 0), [((0, 700), false)]);
}
