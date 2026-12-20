use reqwest::{Client, RequestBuilder};
use serde_json::{json, Value};
use std::{net::TcpListener, process::Stdio, time::Duration};
use tempfile::TempDir;
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, Command},
    time::timeout,
};

pub const HOST: &str = "127.0.0.1";
pub const LIMIT: Duration = Duration::from_secs(15);

pub fn free_port() -> u16 {
    TcpListener::bind((HOST, 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

pub async fn check(request: RequestBuilder, expected: u16) -> Value {
    let response = request.send().await.unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(status, expected, "{body}");
    let value: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        value["status"],
        if expected == 200 { "success" } else { "error" },
        "{body}"
    );
    if expected == 200 {
        value["data"].clone()
    } else {
        value["code"].clone()
    }
}

pub struct Server {
    child: Child,
    _dir: TempDir,
    token: String,
    pub client: Client,
    pub origin: String,
}

impl Server {
    pub async fn launch() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_netnexus-server"))
            .args([
                "--listen",
                "127.0.0.1:0",
                "--syslog-loopback",
                "--transfer-loopback",
                "--services-loopback",
                "--data-dir",
            ])
            .arg(dir.path())
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(child.stdout.as_mut().unwrap()).lines();
        let line = timeout(LIMIT, lines.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let origin = line.strip_prefix("Listening on ").unwrap().to_string();
        assert!(origin.starts_with("http://127.0.0.1:"));
        let code = std::fs::read_to_string(dir.path().join("access-token")).unwrap();
        let client = Client::builder().no_proxy().timeout(LIMIT).build().unwrap();
        let session = check(
            client
                .post(format!("{origin}/api/v2/session"))
                .header("Origin", &origin)
                .json(&json!({"code":code.trim()})),
            200,
        )
        .await;
        let token = session["token"].as_str().unwrap().to_owned();
        Self {
            child,
            _dir: dir,
            token,
            client,
            origin,
        }
    }
    pub async fn get(&self, path: &str) -> Value {
        check(
            self.client
                .get(format!("{}/api/v2/{path}", self.origin))
                .bearer_auth(&self.token),
            200,
        )
        .await
    }
    pub fn put(&self, path: &str, body: Value) -> RequestBuilder {
        self.client
            .put(format!("{}/api/v2/{path}", self.origin))
            .bearer_auth(&self.token)
            .header("Origin", &self.origin)
            .json(&body)
    }
    pub async fn config(&self, name: &str, body: Value) -> Value {
        let path = format!("{name}/config");
        let current = self.get(&path).await;
        check(
            self.put(&path, body)
                .header("If-Match", current["revision"].to_string()),
            200,
        )
        .await
    }
    pub async fn bmp(&self, running: bool) {
        let cfg = self.get("bmp/config").await;
        let status = check(
            self.put(
                "bmp/runtime",
                json!({"running":running,"revision":cfg["revision"]}),
            ),
            200,
        )
        .await;
        assert_eq!(status["running"], running);
    }
    pub async fn shutdown(mut self) {
        #[cfg(unix)]
        {
            let pid = self.child.id().unwrap();
            assert!(pid > 1 && pid <= i32::MAX as u32);
            // Only signal the server we spawned. The child is still owned and unreaped.
            assert_eq!(unsafe { libc::kill(pid as i32, libc::SIGTERM) }, 0);
            assert!(timeout(LIMIT, self.child.wait())
                .await
                .unwrap()
                .unwrap()
                .success());
        }
        #[cfg(not(unix))]
        self.child.kill().await.unwrap();
    }
}
