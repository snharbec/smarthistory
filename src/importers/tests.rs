use super::*;

fn entry(command: &str, timestamp: Option<i64>, seconds: Option<i64>) -> Entry {
    Entry { command: command.to_string(), timestamp, duration_ms: seconds.map(|s| s * 1000) }
}

fn db() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    crate::init_schema(&conn).unwrap();
    conn
}

fn commands(conn: &Connection) -> Vec<(String, i64)> {
    conn.prepare("SELECT command, timestamp FROM history ORDER BY timestamp")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

/// As written by zsh 5.9.
#[test]
fn reads_what_zsh_writes() {
    let file = b": 1798655675:0;echo gr\xc3\xbcn\n: 1798655676:12;for a in 1 2; do\\\n echo $a\\\ndone\n\
        : 1798655677:0;echo end\\ \nplain\n\\: 12:3;no\necho \"a\\\\\nb\"\n: 1798655678:0;stra\xc3\x83\xbfe\n\n";
    assert_eq!(
        parse_zsh(file),
        [
            entry("echo grün", Some(1798655675), None),
            entry("for a in 1 2; do\n echo $a\ndone", Some(1798655676), Some(12)),
            entry("echo end\\", Some(1798655677), None),
            entry("plain", None, None),
            entry(": 12:3;no", None, None),
            entry("echo \"a\\\nb\"", None, None),
            entry("straße", Some(1798655678), None),
        ]
    );
    // Cut off inside a command, and not text at all.
    assert_eq!(parse_zsh(b"echo a\\")[0].command, "echo a\\");
    assert_eq!(parse_zsh(b"\xff\x83").len(), 1);
}

#[test]
fn reads_what_bash_writes() {
    let timed = b"#100\nls\n#101\nfor a in 1; do\n echo\n\ndone\n#102\n#123 comment\n";
    assert_eq!(
        parse_bash(timed),
        [
            entry("ls", Some(100), None),
            entry("for a in 1; do\n echo\n\ndone", Some(101), None),
            entry("#123 comment", Some(102), None),
        ]
    );
    // Times were switched on later: one command per line, as in bash.
    assert_eq!(
        parse_bash(b"ls\n\nmake\n#100\npwd\ndate\n"),
        [
            entry("ls", None, None),
            entry("make", None, None),
            entry("pwd", Some(100), None),
            entry("date", Some(100), None),
        ]
    );
}

#[test]
fn commands_without_a_time_keep_their_order() {
    let all = |times: &[Option<i64>]| times.iter().map(|t| entry("x", *t, None)).collect::<Vec<_>>();
    assert_eq!(times(&all(&[None, None, None]), 100), [97, 98, 99]);
    assert_eq!(times(&all(&[None, Some(50), None, Some(60), None]), 100), [49, 50, 59, 60, 60]);
    assert!(times(&all(&[]), 100).is_empty());
}

#[test]
fn adds_only_what_is_new_and_wanted() {
    let conn = db();
    let mut cfg = Config::default();
    cfg.parse_multi(&["history.ignore=*token=*"]);
    for (command, timestamp) in [("make", 500), ("login hunter2", 600)] {
        conn.execute(
            "INSERT INTO history (command, directory, session_id, exit_code, timestamp) VALUES (?1, '/', 's', 0, ?2)",
            params![command, timestamp],
        )
        .unwrap();
    }
    crate::deletions::delete_history(&conn, "SELECT id FROM history WHERE command LIKE 'login%'", &[]).unwrap();
    let file = parse_bash(b"ls\npwd\nls\nmake\nlogin hunter2\nexport token=1\n secret\n");
    let counts = add(&conn, &file, Shell::Bash, 9000, &cfg).unwrap();
    assert_eq!(counts, Counts { added: 2, known: 1, left_out: 3 });
    assert_eq!(commands(&conn), [("pwd".to_string(), 494), ("ls".to_string(), 495), ("make".to_string(), 500)]);
    // Again, and from another shell.
    assert_eq!(add(&conn, &file, Shell::Zsh, 9000, &cfg).unwrap().added, 0);
    // A sync has to send them, though they are old.
    let opts = crate::ExportOptions { changed_since: Some(9000), ..Default::default() };
    assert_eq!(crate::build_export(&conn, &opts, "here").unwrap().history.len(), 2);
}

#[test]
fn takes_over_what_atuin_knows() {
    let (conn, atuin) = (db(), Connection::open_in_memory().unwrap());
    atuin
        .execute_batch(
            "CREATE TABLE history (id TEXT, timestamp INTEGER, duration INTEGER, exit INTEGER, command TEXT, cwd TEXT, session TEXT);
             INSERT INTO history VALUES ('1', 100000000000, 2500000000, 1, 'make', '/src', 'a'),
                                        ('2', 101000000000, -1, 0, 'ls', '/src', 'a');",
        )
        .unwrap();
    assert_eq!(add_atuin(&conn, &atuin, &Config::default()).unwrap(), 2);
    let row = |command: &str| {
        conn.query_row(
            "SELECT timestamp, duration_ms, exit_code, directory FROM history WHERE command = ?1",
            [command],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<i64>>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?)),
        )
        .unwrap()
    };
    assert_eq!(row("make"), (100, Some(2500), 1, "/src".to_string()));
    assert_eq!(row("ls").1, None);
    crate::deletions::delete_history(&conn, "SELECT id FROM history WHERE command = 'ls'", &[]).unwrap();
    assert_eq!(add_atuin(&conn, &atuin, &Config::default()).unwrap(), 0);
}
