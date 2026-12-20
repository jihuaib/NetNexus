//! Each trial owns its process, access code, revision and independent data directory.
use anyhow::{ensure, Context, Result};
use reqwest::{blocking::Client, redirect::Policy, Method};
use serde_json::{json, Value};
use std::{
    fs,
    io::{BufRead, BufReader},
    net::{Ipv4Addr, SocketAddrV4, TcpListener},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

pub(super) const POLL: Duration = Duration::from_millis(25);
const STARTUP_TIMEOUT: Duration = Duration::from_secs(60);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
const QUERY_TIMEOUT: Duration = Duration::from_secs(1200);
const EXIT_TIMEOUT: Duration = Duration::from_secs(30);

struct Process {
    child: Child,
    code: PathBuf,
}

impl Drop for Process {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        let _ = fs::remove_file(&self.code);
    }
}

impl Process {
    fn launch(binary: &Path, directory: &Path) -> Result<(Self, String)> {
        let child = Command::new(binary)
            .arg("--data-dir")
            .arg(directory)
            .args([
                "--listen",
                "127.0.0.1:0",
                "--syslog-loopback",
                "--transfer-loopback",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut process = Self {
            child,
            code: directory.join("access-token"),
        };
        let stdout = process
            .child
            .stdout
            .take()
            .context("missing server stdout")?;
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Some(origin) = line.strip_prefix("Listening on http://") {
                    let _ = tx.send(origin.to_owned());
                }
            }
        });
        let addr: SocketAddrV4 = rx
            .recv_timeout(STARTUP_TIMEOUT)
            .context("server did not print a listening address")?
            .parse()?;
        ensure!(
            *addr.ip() == Ipv4Addr::LOCALHOST && addr.port() > 0,
            "invalid management address"
        );
        Ok((process, format!("http://{addr}")))
    }

    fn stop(&mut self) -> Result<()> {
        #[cfg(unix)]
        {
            ensure!(
                self.child.try_wait()?.is_none(),
                "server exited before shutdown"
            );
            let status = Command::new("kill")
                .args(["-TERM", &self.child.id().to_string()])
                .status()?;
            ensure!(status.success(), "could not stop benchmark server");
        }
        // On Windows, the BMP runtime is already stopped via HTTP. Terminate
        // only the isolated server process after the database has been closed.
        #[cfg(not(unix))]
        self.child.kill()?;
        let deadline = Instant::now() + EXIT_TIMEOUT;
        loop {
            if let Some(status) = self.child.try_wait()? {
                ensure!(
                    !cfg!(unix) || status.success(),
                    "server exited with {status}"
                );
                return Ok(());
            }
            ensure!(Instant::now() < deadline, "server shutdown timed out");
            thread::sleep(POLL);
        }
    }
}

pub(super) struct Server {
    process: Process,
    origin: String,
    token: String,
    client: Client,
    revision: u64,
    pub address: SocketAddrV4,
    pub config: Value,
}

impl Server {
    pub fn new(binary: &Path, directory: &Path, clients: usize) -> Result<Self> {
        fs::create_dir(directory)?;
        let address = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?.local_addr()?;
        let (process, origin) = Process::launch(binary, directory)?;
        let client = Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .no_proxy()
            .redirect(Policy::none())
            .build()?;
        let mut server = Self {
            process,
            origin,
            token: String::new(),
            client,
            revision: 0,
            address: SocketAddrV4::new(Ipv4Addr::LOCALHOST, address.port()),
            config: Value::Null,
        };
        let code = fs::read_to_string(&server.process.code)?;
        let auth = server.post("session", &json!({"code":code.trim()}))?;
        server.token = auth["token"].as_str().context("login failed")?.to_owned();
        let old = server.get("bmp/config")?;
        let config = server.request(
            Method::PUT,
            "bmp/config",
            Some(&json!({"port":address.port(),"threadCount":clients,"authType":"none"})),
            Some(old["revision"].as_u64().context("missing revision")?),
        )?;
        server.revision = config["revision"]
            .as_u64()
            .context("configuration was not saved")?;
        server.running(true)?;
        server.config = server.get("bmp/runtime")?["config"].take();
        ensure!(
            server.config["threadCount"] == clients,
            "unexpected thread count"
        );
        server.config["port"] = json!("ephemeral");
        Ok(server)
    }

    fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        revision: Option<u64>,
    ) -> Result<Value> {
        let mut request = self
            .client
            .request(method, format!("{}/api/v2/{path}", self.origin))
            .header("Origin", &self.origin);
        if !self.token.is_empty() {
            request = request.bearer_auth(&self.token);
        }
        if let Some(value) = revision {
            request = request.header("If-Match", value.to_string());
        }
        if let Some(body) = body {
            request = request.json(body);
        }
        let response = request.send()?;
        let status = response.status();
        let mut doc: Value = response.json()?;
        ensure!(
            status == 200 && doc["status"] == "success",
            "{path} {status} {}",
            doc["msg"]
        );
        Ok(doc["data"].take())
    }
    fn running(&self, on: bool) -> Result<()> {
        self.request(
            Method::PUT,
            "bmp/runtime",
            Some(&json!({"running":on,"revision":self.revision})),
            None,
        )?;
        Ok(())
    }
    pub fn get(&self, path: &str) -> Result<Value> {
        self.request(Method::GET, path, None, None)
    }
    pub fn post(&self, path: &str, body: &Value) -> Result<Value> {
        self.request(Method::POST, path, Some(body), None)
    }
    pub fn stop(mut self) -> Result<()> {
        self.running(false)?;
        self.process.stop()
    }
}

pub(super) fn poll(
    read: impl Fn() -> Result<Value>,
    test: impl Fn(&Value) -> bool,
) -> Result<(Value, usize, f64)> {
    let end = Instant::now() + QUERY_TIMEOUT;
    let mut tries = 0;
    let mut max_ms = 0f64;
    loop {
        let start = Instant::now();
        let data = read()?;
        tries += 1;
        max_ms = max_ms.max(start.elapsed().as_secs_f64() * 1e3);
        if test(&data) {
            return Ok((data, tries, max_ms));
        }
        ensure!(
            Instant::now() < end,
            "commit marker or client registration timed out"
        );
        thread::sleep(POLL);
    }
}
