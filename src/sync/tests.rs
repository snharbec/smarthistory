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
