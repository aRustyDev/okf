use std::error::Error;

use lbug::Value;
use okf_store::{OpenError, connect, open, open_with_timeout};
use std::time::Duration;

#[test]
fn persists_graph_and_supports_incoming_traversal() -> Result<(), Box<dyn Error>> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("graph.lbdb");
    {
        let database = open(&path, false)?;
        let connection = connect(&database)?;
        connection.query("CREATE NODE TABLE File(id STRING, PRIMARY KEY(id))")?;
        connection
            .query("CREATE REL TABLE References(FROM File TO File, kind STRING, line INT64)")?;
        connection.query("CREATE (:File {id: 'tables/users.md'})")?;
        connection.query("CREATE (:File {id: 'tables/orders.md'})")?;
        connection.query("MATCH (a:File {id: 'tables/orders.md'}), (b:File {id: 'tables/users.md'}) CREATE (a)-[:References {kind: 'body', line: 12}]->(b)")?;
        connection.query("CHECKPOINT")?;
    }
    let reader = open(&path, true)?;
    let connection = connect(&reader)?;
    let rows: Vec<_> = connection.query("MATCH (source:File)-[r:References]->(target:File {id: 'tables/users.md'}) RETURN source.id, r.kind, r.line")?.collect::<Result<_, _>>()?;
    assert_eq!(
        rows,
        vec![vec![
            Value::String("tables/orders.md".into()),
            Value::String("body".into()),
            Value::Int64(12)
        ]]
    );
    assert!(
        connection
            .query("CREATE (:File {id: 'blocked.md'})")
            .is_err()
    );
    Ok(())
}

#[test]
fn immutable_generation_can_be_read_while_another_is_written() -> Result<(), Box<dyn Error>> {
    let directory = tempfile::tempdir()?;
    let published = directory.path().join("published.lbdb");
    let staging = directory.path().join("staging.lbdb");
    {
        let database = open(&published, false)?;
        connect(&database)?.query("CREATE NODE TABLE File(id STRING, PRIMARY KEY(id))")?;
    }
    let reader = open(&published, true)?;
    let staging_writer = open(&staging, false)?;
    connect(&staging_writer)?.query("CREATE NODE TABLE File(id STRING, PRIMARY KEY(id))")?;
    let second_reader = open(&published, true)?;
    assert!(
        connect(&reader)?
            .query("MATCH (f:File) RETURN f.id")?
            .next()
            .is_none()
    );
    assert!(
        connect(&second_reader)?
            .query("MATCH (f:File) RETURN f.id")?
            .next()
            .is_none()
    );
    Ok(())
}

#[test]
fn child_open_probe() {
    let Ok(path) = std::env::var("OKF_STORE_PROBE_PATH") else {
        return;
    };
    let read_only = std::env::var("OKF_STORE_PROBE_MODE").unwrap() == "read";
    let expect_contention = std::env::var("OKF_STORE_PROBE_CONTENTION").unwrap() == "true";
    let result = open_with_timeout(path, read_only, Duration::from_millis(100));
    if expect_contention {
        assert!(
            matches!(result, Err(OpenError::Lease(error)) if error.kind() == std::io::ErrorKind::WouldBlock)
        );
    } else {
        let database = result.expect("database opens in child process");
        connect(&database)
            .unwrap()
            .query("MATCH (f:File) RETURN f.id")
            .unwrap();
    }
}

#[test]
fn leases_coordinate_readers_and_writers_across_processes() -> Result<(), Box<dyn Error>> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("published.lbdb");
    {
        let writer = open(&path, false)?;
        connect(&writer)?.query("CREATE NODE TABLE File(id STRING, PRIMARY KEY(id))")?;
    }
    let run_probe = |mode, contention| {
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "child_open_probe"])
            .env("OKF_STORE_PROBE_PATH", &path)
            .env("OKF_STORE_PROBE_MODE", mode)
            .env("OKF_STORE_PROBE_CONTENTION", contention)
            .output()
    };
    let reader = open(&path, true)?;
    for (mode, contention) in [("read", "false"), ("write", "true")] {
        let result = run_probe(mode, contention)?;
        assert!(
            result.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
    }
    drop(reader);
    let writer = open(&path, false)?;
    for (mode, contention) in [("read", "true"), ("write", "true")] {
        let result = run_probe(mode, contention)?;
        assert!(
            result.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
    }
    drop(writer);
    let result = run_probe("write", "false")?;
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stdout)
    );
    Ok(())
}
