use super::*;

fn peers_db() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    ensure_sync_peers_table(&conn).unwrap();
    conn
}

#[test]
fn unknown_peer_has_no_positions() {
    let conn = peers_db();
    assert_eq!(load_peer(&conn, "laptop").unwrap(), PeerState::default());
}

#[test]
fn pull_and_push_positions_are_stored_separately() {
    let conn = peers_db();
    save_pulled(&conn, "laptop", 100, Some("laptop")).unwrap();
    save_pushed(&conn, "laptop", 200).unwrap();
    // A later pull from an older smarthistory that doesn't report its
    // host keeps the known one.
    save_pulled(&conn, "laptop", 300, None).unwrap();
    assert_eq!(
        load_peer(&conn, "laptop").unwrap(),
        PeerState {
            peer_host: Some("laptop".to_string()),
            pulled_until: Some(300),
            pushed_until: Some(200),
        }
    );
    assert_eq!(load_peer(&conn, "desk").unwrap(), PeerState::default());
}

#[test]
fn start_from_prefers_since_then_position() {
    assert_eq!(start_from(Some("7d"), Some(1000)), Some("7d".to_string()));
    assert_eq!(
        start_from(None, Some(1000)),
        Some((1000 - OVERLAP_SECS).to_string())
    );
    assert_eq!(start_from(None, None), None);
}

#[test]
fn a_narrower_since_keeps_the_stored_position() {
    // Stored position 3 days back; `--since 1h` doesn't reach it.
    let now = 1_000_000;
    let three_days_ago = now - 3 * 86_400;
    assert!(!may_store_position(Some("1h"), Some(three_days_ago), now));
    // A window reaching back past it may move it.
    assert!(may_store_position(Some("4d"), Some(three_days_ago), now));
    assert!(may_store_position(Some("1"), Some(three_days_ago), now));
    // No `--since`, or the first sync with this peer.
    assert!(may_store_position(None, Some(three_days_ago), now));
    assert!(may_store_position(Some("1h"), None, now));
}

fn sync_opts(pull: bool) -> SyncOptions {
    SyncOptions {
        since: None,
        push: true,
        pull,
        with_output: false,
        remote_command: "smarthistory".to_string(),
    }
}

#[test]
fn sync_rejects_a_host_that_ssh_would_read_as_an_option() {
    let conn = peers_db();
    let err = sync(&conn, "-oProxyCommand=true", &sync_opts(true)).unwrap_err();
    assert!(err.to_string().contains("not a host name"), "{err}");
}

/// Once a peer has reported this machine's own host label, syncing
/// with it refuses before running anything.
#[test]
fn sync_refuses_a_peer_with_this_machines_name() {
    let conn = peers_db();
    let local = crate::util::local_host_label();
    if local.is_empty() {
        return;
    }
    save_pulled(&conn, "twin", 1, Some(&local)).unwrap();
    let err = sync(&conn, "twin", &sync_opts(false)).unwrap_err();
    assert!(err.to_string().contains("SMARTHISTORY_HOST"), "{err}");
}
