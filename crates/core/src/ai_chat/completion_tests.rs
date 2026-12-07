fn completion_storage() -> (StorageManager, i64) {
    let storage = temp_storage();
    storage.register(SessionRepository::new(storage.connection()));
    storage.register(MessageRepository::new(storage.connection()));
    let (sid, _) = smol::block_on(AiChatPanel::prepare_send(
        storage.clone(),
        None,
        "provider".into(),
        "A".into(),
        10,
        false,
    ))
    .unwrap();
    (storage, sid)
}

fn prepare_after_completion(storage: &StorageManager, sid: i64) -> Vec<String> {
    let (_, history) = smol::block_on(AiChatPanel::prepare_send(
        storage.clone(),
        Some(sid),
        "provider".into(),
        "B".into(),
        10,
        false,
    ))
    .unwrap();
    history.iter().map(Message::content_as_text).collect()
}

fn stored_completion_messages(storage: &StorageManager, sid: i64) -> Vec<String> {
    storage
        .get::<MessageRepository>()
        .unwrap()
        .list_by_session(sid)
        .unwrap()
        .into_iter()
        .map(|message| message.content)
        .collect()
}

#[test]
fn queued_completion_after_cancel_does_not_write_into_retry_history() {
    let (storage, sid) = completion_storage();
    let mut loads = HistoryLoadState::default();
    let generation = loads.begin();
    let mut gate = SendPreparationState::default();
    let (events, queued) = std::sync::mpsc::channel();
    events.send("reply A".to_owned()).unwrap();
    assert!(!gate.cancel());
    loads.begin();
    assert!(gate.begin());
    let history = prepare_after_completion(&storage, sid);
    gate.finish();
    let content = queued.recv().unwrap();
    if gate.begin_completion(&loads, generation) {
        let worker_storage = storage.clone();
        smol::block_on(repository_io(move || {
            SessionService::new(worker_storage).add_assistant_message(sid, content)
        }))
        .unwrap();
        gate.finish_completion(None);
    }
    assert_eq!(history, ["A", "B"]);
    assert_eq!(stored_completion_messages(&storage, sid), ["A", "B"]);
}

#[test]
fn accepted_completion_blocks_retry_across_session_reload_until_saved() {
    let (storage, sid) = completion_storage();
    let mut loads = HistoryLoadState::default();
    let generation = loads.begin();
    let mut gate = SendPreparationState::default();
    assert!(gate.begin_completion(&loads, generation));
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let worker_storage = storage.clone();
    let worker = std::thread::spawn(move || {
        smol::block_on(repository_io(move || {
            started_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            SessionService::new(worker_storage).add_assistant_message(sid, "reply A".into())
        }))
        .unwrap()
    });
    started_rx.recv().unwrap();
    loads.begin();
    assert_eq!(stored_completion_messages(&storage, sid), ["A"]);
    let early_retry = gate.begin();
    let early_history = early_retry.then(|| prepare_after_completion(&storage, sid));
    release_tx.send(()).unwrap();
    worker.join().unwrap();
    gate.finish_completion(None);
    let history = early_history.unwrap_or_else(|| {
        assert!(gate.begin());
        prepare_after_completion(&storage, sid)
    });
    gate.finish();
    assert_eq!(
        stored_completion_messages(&storage, sid),
        ["A", "reply A", "B"]
    );
    assert_eq!(history, ["A", "reply A", "B"]);
    assert!(
        !early_retry,
        "reloading a session must retain its persistence gate"
    );
}

#[test]
fn failed_completion_after_navigation_keeps_error_outside_reloaded_history() {
    let (storage, sid) = completion_storage();
    storage.connection().with_connection(|conn| {
        conn.execute_batch("CREATE TRIGGER reject_assistant BEFORE INSERT ON chat_messages WHEN NEW.role = 'assistant' BEGIN SELECT RAISE(FAIL, 'test-save-failure'); END")?;
        Ok(())
    }).unwrap();
    let mut loads = HistoryLoadState::default();
    let generation = loads.begin();
    let mut gate = SendPreparationState::default();
    assert!(gate.begin_completion(&loads, generation));
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let worker_storage = storage.clone();
    let worker = std::thread::spawn(move || {
        smol::block_on(repository_io(move || {
            started_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            SessionService::new(worker_storage).add_assistant_message(sid, "unsaved reply".into())
        }))
    });
    started_rx.recv().unwrap();
    loads.begin();
    release_tx.send(()).unwrap();
    let result = worker.join().unwrap();
    assert!(result.is_err());
    gate.finish_completion(completion_save_error(result));
    assert!(!loads.accepts(generation));
    let reloaded = storage
        .get::<MessageRepository>()
        .unwrap()
        .list_before(sid, None, 101)
        .unwrap();
    assert_eq!(reloaded.len(), 1);
    assert_eq!(reloaded[0].content, "A");
    assert!(
        gate.completion_error()
            .is_some_and(|error| error.contains("test-save-failure")),
        "navigation and history reload must preserve the failed-save notice"
    );
    assert!(!gate.is_pending());
    assert_eq!(stored_completion_messages(&storage, sid), ["A"]);
    gate.dismiss_completion_error();
    assert!(gate.completion_error().is_none());
}
