//! The hold puts its task and deletes it.

use std::sync::{Arc, Mutex};

use tokio::net::UnixListener;

use super::*;

#[tokio::test]
async fn a_hold_puts_the_task_and_deletes_it_at_its_drop() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("api.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = Arc::clone(&seen);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut buf = vec![0_u8; 4096];
            let read = stream.read(&mut buf).await.unwrap();
            let text = String::from_utf8_lossy(&buf[..read]).into_owned();
            log.lock()
                .unwrap()
                .push(text.lines().next().unwrap_or_default().to_owned());
            stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.unwrap();
        }
    });
    let wait_for = async |count: usize| {
        for _ in 0..200 {
            if seen.lock().unwrap().len() >= count {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        seen.lock().unwrap().clone()
    };
    let hold = Hold::start(&socket);
    assert_eq!(wait_for(1).await, ["PUT /v1/tasks/lg-brain-build HTTP/1.1"]);
    drop(hold);
    assert_eq!(
        wait_for(2).await[1],
        "DELETE /v1/tasks/lg-brain-build HTTP/1.1"
    );
}

#[tokio::test]
async fn a_host_with_no_sprite_api_holds_nothing() {
    let hold = Hold::start(Path::new("/no/such/socket"));
    assert!(hold.end.is_none());
}
