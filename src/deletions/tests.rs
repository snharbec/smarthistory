use super::*;

fn db() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    crate::init_schema(&conn).unwrap();
    conn
}

fn add(conn: &Connection, command: &str, timestamp: i64) {
    conn.execute(
        "INSERT INTO history (command, directory, session_id, exit_code, timestamp) VALUES (?1, '/d', 's', 0, ?2)",
        params![command, timestamp],
    )
    .unwrap();
}

fn commands(conn: &Connection) -> Vec<String> {
    conn.prepare("SELECT command FROM history ORDER BY command")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn comment(conn: &Connection, command: &str) -> Option<(String, Option<i64>)> {
    conn.query_row("SELECT comment, updated_at FROM command_comments WHERE command = ?1", [command], |r| {
        Ok((r.get(0)?, r.get(1)?))
    })
    .optional()
    .unwrap()
}

#[test]
fn deleting_takes_the_output_along_and_keeps_only_a_hash() {
    let conn = db();
    add(&conn, "login hunter2", 100);
    add(&conn, "ls", 101);
    conn.execute("INSERT INTO history_output (history_id, output) SELECT id, 'x' FROM history", []).unwrap();
    let n = delete_history(&conn, "SELECT id FROM history WHERE command LIKE ?1", &[&"login%"]).unwrap();
    assert_eq!((n, commands(&conn)), (1, vec!["ls".to_string()]));
    let outputs: i64 = conn.query_row("SELECT COUNT(*) FROM history_output", [], |r| r.get(0)).unwrap();
    assert_eq!(outputs, 1);
    let kept = serde_json::to_string(&list(&conn, None).unwrap()).unwrap();
    assert!(kept.contains("100") && !kept.contains("hunter2") && !kept.contains("login"), "{kept}");
}

#[test]
fn a_deletion_reaches_older_runs_only() {
    let (here, there) = (db(), db());
    add(&here, "a", 100);
    add(&here, "b", 100);
    add(&there, "a", 100);
    add(&there, "b", 150);
    add(&there, "c", 1);
    delete_history(&here, "SELECT id FROM history", &[]).unwrap();
    let deletions = list(&here, None).unwrap();
    assert_eq!(apply(&there, &deletions).unwrap(), 1);
    assert_eq!(commands(&there), ["b", "c"], "b ran again since");

    // Passed on to a third machine, but not again and again.
    assert_eq!(list(&there, None).unwrap().len(), 2);
    there.execute("UPDATE deletions SET changed_at = 5", []).unwrap();
    assert_eq!(apply(&there, &deletions).unwrap(), 0);
    assert!(list(&there, Some(6)).unwrap().is_empty());

    let deleted = Deleted::load(&here).unwrap();
    assert!(deleted.entry("a", "/d", "s", 100) && !deleted.entry("a", "/d", "s", 101));
    assert!(!deleted.entry("a", "/other", "s", 1));
    assert!(deleted.command("a") && !deleted.command("c"));
    forget_entry(&here, "a", "/d", "s").unwrap();
    assert!(!Deleted::load(&here).unwrap().entry("a", "/d", "s", 100));
}

#[test]
fn a_comment_set_again_outlives_its_deletion() {
    let (here, there) = (db(), db());
    for conn in [&here, &there] {
        crate::add_comment(conn, "ls", "list").unwrap();
    }
    assert!(comment(&here, "ls").unwrap().1.is_some(), "the trigger notes the time");
    assert!(delete_comment(&here, "ls").unwrap());
    assert!(!delete_comment(&here, "ls").unwrap());
    let deleted = Deleted::load(&here).unwrap();
    assert!(deleted.comment("ls", None) && deleted.comment("ls", Some(now() - 1)));
    assert!(!deleted.comment("ls", Some(now() + 5)));
    apply(&there, &list(&here, None).unwrap()).unwrap();
    assert_eq!(comment(&there, "ls"), None);

    crate::add_comment(&there, "ls", "again").unwrap();
    there.execute("UPDATE command_comments SET updated_at = updated_at + 5", []).unwrap();
    there.execute("DELETE FROM deletions", []).unwrap();
    apply(&there, &list(&here, None).unwrap()).unwrap();
    assert!(comment(&there, "ls").is_some());
}

#[test]
fn changing_a_comment_updates_its_time() {
    let conn = db();
    crate::add_comment(&conn, "ls", "one").unwrap();
    conn.execute("UPDATE command_comments SET updated_at = 7", []).unwrap();
    crate::add_comment(&conn, "ls", "one").unwrap();
    assert_eq!(comment(&conn, "ls").unwrap().1, Some(7), "nothing changed");
    crate::add_comment(&conn, "ls", "two").unwrap();
    assert!(comment(&conn, "ls").unwrap().1.unwrap() > 7);
}
