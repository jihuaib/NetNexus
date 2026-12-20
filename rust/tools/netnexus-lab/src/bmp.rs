//! BMP sample sessions and streamed routing-table loads.
pub(crate) mod frames;
mod options;
mod scale;
pub(crate) mod scenarios;

use anyhow::{bail, Result};
use options::Options;
use std::{
    io::{self, Read, Write},
    net::{Shutdown, TcpStream},
    thread,
    time::Duration,
};
use tokio::{io::AsyncReadExt, signal, sync::oneshot};

const DUMP_WIDTH: usize = 16;

fn connect(opts: &Options) -> Result<TcpStream> {
    let Ok(port) = u16::try_from(opts.port) else {
        bail!(
            "Port should be >= 0 and < 65536. Received type number ({}).",
            opts.port
        );
    };
    let host = if opts.host.is_empty() {
        "localhost"
    } else {
        &opts.host
    };
    let socket = TcpStream::connect((host, port)).map_err(|error| {
        let detail = match error.kind() {
            io::ErrorKind::ConnectionRefused => format!("connect ECONNREFUSED {host}:{port}"),
            io::ErrorKind::TimedOut => format!("connect ETIMEDOUT {host}:{port}"),
            _ => error.to_string(),
        };
        eprintln!("BMP mock connection error: {detail}");
        anyhow::anyhow!(detail)
    })?;
    socket.set_nodelay(true)?;
    println!("connected to BMP server {}:{}", opts.host, opts.port);
    Ok(socket)
}

fn dump(data: &[u8]) -> Result<()> {
    let mut stdout = io::stdout().lock();
    for line in data.chunks(DUMP_WIDTH) {
        for (col, byte) in line.iter().enumerate() {
            if col != 0 {
                stdout.write_all(b" ")?;
            }
            write!(stdout, "{byte:02X}")?;
        }
        writeln!(stdout)?;
    }
    Ok(())
}

async fn command() {
    // Stdin may never close. Keep the blocking read off Tokio's thread pool
    // so a socket close or a signal can terminate the command independently.
    let (sender, receiver) = oneshot::channel();
    thread::spawn(move || {
        let mut buf = [0u8; 4096];
        let mut input = io::stdin().lock();
        while let Ok(n) = input.read(&mut buf) {
            if n == 0 {
                break;
            }
            if String::from_utf8_lossy(&buf[..n])
                .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .any(|s| matches!(s, "disconnect" | "quit" | "exit"))
            {
                let _ = sender.send(());
                break;
            }
        }
    });
    if receiver.await.is_err() {
        std::future::pending::<()>().await;
    }
}

async fn terminated() -> io::Result<()> {
    #[cfg(unix)]
    {
        let mut term = signal::unix::signal(signal::unix::SignalKind::terminate())?;
        tokio::select! {
            result = signal::ctrl_c() => result,
            _ = term.recv() => Ok(()),
        }
    }
    #[cfg(not(unix))]
    signal::ctrl_c().await
}

async fn keep_open(socket: TcpStream, scale: bool) -> Result<()> {
    socket.set_nonblocking(true)?;
    let mut socket = tokio::net::TcpStream::from_std(socket)?;
    if scale {
        println!("keeping BMP TCP connection open, press Ctrl+C to stop");
    } else {
        println!("mock data sent; keeping BMP TCP connection open, press Ctrl+C to stop");
    }
    let mut buf = [0; 1024];
    let stop = terminated();
    let stdin = command();
    tokio::pin!(stop, stdin);
    loop {
        tokio::select! {
            result = socket.read(&mut buf) => match result {
                Ok(0) => return Ok(()),
                Ok(_) => continue,
                Err(error) => bail!("BMP mock connection error: {error}"),
            },
            _ = &mut stdin, if !scale => break,
            result = &mut stop => {
                result?;
                break;
            },
        }
    }
    socket.into_std()?.shutdown(Shutdown::Write)?;
    Ok(())
}

pub fn run(args: &[String], scale: bool) -> Result<()> {
    let opts = Options::parse(args, scale)?;
    if opts.help {
        print!(
            "{}",
            if scale {
                include_str!("bmp/scale-help.txt")
            } else {
                include_str!("bmp/help.txt")
            }
        );
        return Ok(());
    }
    let mut socket;
    if scale {
        scale::plan(&opts)?;
        if opts.dry {
            return scale::send(&opts, None);
        }
        socket = connect(&opts)?;
        scale::send(&opts, Some(&mut socket))?;
    } else {
        let messages = if opts.history {
            print!("{}", include_str!("bmp/history.txt"));
            scenarios::history()?
        } else {
            scenarios::full(opts.routes)?
        };
        socket = connect(&opts)?;
        for (name, data) in messages {
            socket
                .write_all(&data)
                .map_err(|error| anyhow::anyhow!("BMP mock connection error: {error}"))?;
            println!("sent {name} ({} bytes)", data.len());
            if opts.dump {
                dump(&data)?;
            }
            if opts.interval > 0 {
                thread::sleep(Duration::from_millis(opts.interval));
            }
        }
    }
    if opts.once {
        socket.shutdown(Shutdown::Write)?;
    } else {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(keep_open(socket, scale))?;
    }
    if !scale {
        println!("BMP mock connection closed");
    }
    Ok(())
}
