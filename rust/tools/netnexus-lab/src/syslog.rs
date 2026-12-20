//! Syslog sender for RFC 3164 / 5424 parsing and RFC 6587 stream framing checks.
use crate::transfer_utils::{self, flag, option, port, resolve};
use anyhow::{ensure, Context, Result};
use chrono::{Local, SecondsFormat, Utc};
use std::{
    io::{self, ErrorKind},
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    num::NonZeroUsize,
    time::Duration,
};
use tokio::{
    io::AsyncWriteExt,
    net::{TcpStream, UdpSocket},
    time::{sleep, timeout},
};

const DEFAULT_PORT: &str = "514";
const DEFAULT_TIMEOUT_MS: &str = "3000";
const DEFAULT_OVERSIZE_BYTES: &str = "9000";
const CHUNK_DELAY: Duration = Duration::from_millis(50);
const BANNER: &str = "============================================================";
const OVERSIZE: &str = "oversize-message";

struct Scenario {
    id: &'static str,
    title: &'static str,
    expected: &'static str,
    message: String,
}

fn rfc3164() -> String {
    Local::now().format("%b %e %T").to_string()
}

fn rfc5424() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn scenarios(errors: bool, oversize: usize) -> Vec<Scenario> {
    let legacy = rfc3164();
    let iso = rfc5424();
    let mut cases = vec![
        Scenario {
            id: "rfc3164-with-tag",
            title: "RFC3164 + tag/procId",
            expected: "format=RFC3164, facility=auth, severity=critical",
            message: format!("<34>{legacy} netnexus-client authdemo[4242]: RFC3164 auth critical sample"),
        },
        Scenario {
            id: "rfc3164-no-procid",
            title: "RFC3164 + tag",
            expected: "format=RFC3164, facility=user, severity=notice",
            message: format!("<13>{legacy} netnexus-client app: RFC3164 notice sample"),
        },
        Scenario {
            id: "rfc5424-structured",
            title: "RFC5424 + structured data",
            expected: "format=RFC5424, facility=local4, severity=notice",
            message: format!("<165>1 {iso} netnexus-client syslog-demo 4242 ID47 \
                [exampleSDID@32473 iut=\"3\" eventSource=\"client-script\"] RFC5424 structured data sample"),
        },
        Scenario {
            id: "rfc5424-nil-values",
            title: "RFC5424 + NILVALUE",
            expected: "format=RFC5424, facility=user, severity=info",
            message: format!("<14>1 {iso} netnexus-client syslog-demo - - - RFC5424 nil value sample"),
        },
        Scenario {
            id: "rfc5424-multi-sd",
            title: "RFC5424 + multiple structured data blocks",
            expected: "format=RFC5424, multiple structuredData blocks",
            message: format!("<30>1 {iso} netnexus-client multi-sd 777 MSG99 \
                [meta@32473 env=\"lab\"][trace@32473 request=\"abc-123\"] RFC5424 multiple structured data sample"),
        },
    ];
    if errors {
        cases.extend([
            Scenario {
                id: "raw-missing-pri",
                title: "RAW missing PRI",
                expected: "status=invalid, parseError=缺少PRI字段",
                message: "message without priority from syslog client script".to_owned(),
            },
            Scenario {
                id: "invalid-pri-range",
                title: "PRI out of range",
                expected: "status=invalid, parseError=PRI范围应为0-191",
                message: format!("<999>{legacy} netnexus-client badpri[999]: invalid PRI range sample"),
            },
            Scenario {
                id: "rfc5424-missing-sd",
                title: "RFC5424 missing structured data marker",
                expected: "status=invalid, parseError=RFC5424结构化数据缺失",
                message: format!("<14>1 {iso} netnexus-client app 123 MSGID message without structured data marker"),
            },
            Scenario {
                id: "rfc5424-incomplete-fields",
                title: "RFC5424 incomplete fields",
                expected: "status=invalid, parseError=RFC5424字段不足",
                message: format!("<14>1 {iso} netnexus-client"),
            },
            Scenario {
                id: "rfc5424-broken-sd",
                title: "RFC5424 incomplete structured data",
                expected: "status=invalid, parseError=RFC5424结构化数据不完整",
                message: format!("<14>1 {iso} netnexus-client app - MSGID [broken event started"),
            },
            Scenario {
                id: OVERSIZE,
                title: "Oversize message",
                expected: "UDP/newline/NUL status=truncated；octet-counting 单独发送超限错误帧",
                message: format!("<14>1 {iso} netnexus-client bigmsg - BIG - {}", "x".repeat(oversize)),
            },
        ]);
    }
    cases
}

fn print_list(cases: &[Scenario], errors: bool) {
    println!("Syslog 消息场景:");
    for (i, case) in cases.iter().enumerate() {
        println!("{:02}. {}", i + 1, case.id);
        println!("    {}", case.title);
        println!("    预期: {}", case.expected);
        println!("    长度: {} bytes", case.message.len());
    }
    if errors {
        println!("\nTCP 专用错误/边界场景:");
        println!("  - tcp-octet-split: octet-counting 帧拆成两次 write，验证缓冲重组");
        println!("  - tcp-close-flush: 无分隔符报文在连接关闭时落表");
        println!("  - tcp-octet-zero-length: octet-counting 长度为 0，触发错误记录");
        println!("  - tcp-octet-over-limit: octet-counting 长度超过服务端单条限制，触发错误记录");
    }
}

fn octet_frame(message: &str) -> String {
    format!("{} {message}", message.len())
}

struct Sender {
    addr: SocketAddr,
    wait: Duration,
}

#[derive(Clone, Copy, PartialEq)]
enum Delivery {
    Normal,
    Split,
    AllowReset,
}

impl Sender {
    async fn udp(&self, cases: &[Scenario]) -> Result<usize> {
        println!("\n[UDP] 单报文场景");
        let bind = if self.addr.is_ipv6() {
            "[::]:0"
        } else {
            "0.0.0.0:0"
        };
        for case in cases {
            let socket = UdpSocket::bind(bind).await?;
            let n = socket.send_to(case.message.as_bytes(), self.addr).await?;
            println!("  ✓ UDP/{} ({n} bytes)", case.id);
        }
        Ok(cases.len())
    }

    async fn tcp(&self, payload: &str, delivery: Delivery) -> Result<()> {
        timeout(self.wait, async {
            let mut stream = TcpStream::connect(self.addr).await?;
            let result: io::Result<()> = async {
                let bytes = payload.as_bytes();
                if delivery == Delivery::Split {
                    let (first, second) = bytes.split_at(bytes.len() / 2);
                    for chunk in [first, second] {
                        stream.write_all(chunk).await?;
                        sleep(CHUNK_DELAY).await;
                    }
                } else {
                    stream.write_all(bytes).await?;
                }
                stream.shutdown().await?;
                // The close-flush case relies on the receiver observing EOF.
                tokio::io::copy(&mut stream, &mut tokio::io::sink()).await?;
                Ok(())
            }
            .await;
            match result {
                Err(e)
                    if delivery == Delivery::AllowReset
                        && matches!(
                            e.kind(),
                            ErrorKind::ConnectionReset | ErrorKind::BrokenPipe
                        ) =>
                {
                    Ok(())
                }
                other => other,
            }
        })
        .await
        .with_context(|| format!("TCP发送超时 ({} ms)", self.wait.as_millis()))??;
        Ok(())
    }

    async fn framed(&self, cases: &[Scenario]) -> Result<usize> {
        let mut count = 0;
        for (name, title, separator) in [("newline", "换行", '\n'), ("nul", "NUL ", '\0')] {
            println!("\n[TCP] {title}分帧");
            let mut payload = String::new();
            for case in cases {
                payload.push_str(&case.message);
                payload.push(separator);
            }
            self.tcp(&payload, Delivery::Normal).await?;
            println!(
                "  ✓ TCP/{name} ({} messages, {} bytes)",
                cases.len(),
                payload.len()
            );
            count += cases.len();
        }
        println!("\n[TCP] octet-counting 分帧");
        let mut payload = String::new();
        let mut safe_count = 0;
        for case in cases.iter().filter(|case| case.id != OVERSIZE) {
            payload.push_str(&octet_frame(&case.message));
            safe_count += 1;
        }
        self.tcp(&payload, Delivery::Normal).await?;
        println!(
            "  ✓ TCP/octet-counting ({safe_count} messages, {} bytes)",
            payload.len()
        );
        Ok(count + safe_count)
    }

    async fn boundaries(&self, errors: bool) -> Result<usize> {
        println!("\n[TCP] 边界/错误场景");
        let split = format!(
            "<14>1 {} netnexus-client tcp-split 100 SPLIT - TCP octet-counting split frame sample",
            rfc5424()
        );
        let frame = octet_frame(&split);
        self.tcp(&frame, Delivery::Split).await?;
        println!(
            "  ✓ TCP/octet-counting-split (1 message, {} bytes)",
            frame.len()
        );

        let flush = format!(
            "<13>{} netnexus-client closeflush[100]: TCP close flush sample",
            rfc3164()
        );
        self.tcp(&flush, Delivery::Normal).await?;
        println!("  ✓ TCP/close-flush (1 message, {} bytes)", flush.len());
        let mut sent = 2;
        if errors {
            let over_limit = format!("999999 {split}");
            for (name, data) in [
                ("octet-zero-length", "0 "),
                ("octet-over-limit", over_limit.as_str()),
            ] {
                self.tcp(data, Delivery::AllowReset).await?;
                println!(
                    "  ✓ TCP/{name} (expected error record, {} bytes)",
                    data.len()
                );
                sent += 1;
            }
        }
        Ok(sent)
    }
}

fn enabled(value: bool) -> &'static str {
    if value {
        "启用"
    } else {
        "跳过"
    }
}

pub fn run(args: &[String]) -> Result<()> {
    let v6 = flag(args, "--v6");
    let host = option(args, "--server", if v6 { "::1" } else { "127.0.0.1" });
    let ipv6 = v6 || host.parse::<Ipv6Addr>().is_ok();
    let port = port(args, DEFAULT_PORT)?;
    ensure!(port != 0, "--port 端口非法: {port}");
    let wait = transfer_utils::timeout(args, DEFAULT_TIMEOUT_MS)?;
    let raw = option(args, "--oversize-bytes", DEFAULT_OVERSIZE_BYTES);
    let oversize = raw
        .parse::<NonZeroUsize>()
        .with_context(|| format!("--oversize-bytes 参数非法: {raw}"))?
        .get();
    let udp = !flag(args, "--tcp-only");
    let tcp = !flag(args, "--udp-only");
    let errors = !flag(args, "--no-error-cases");
    let dry = flag(args, "--dry-run");
    ensure!(udp || tcp, "--udp-only 和 --tcp-only 不能同时使用");
    ensure!(
        !ipv6 || host.parse::<Ipv4Addr>().is_err(),
        "--v6 模式下 --server 必须是 IPv6 地址，当前值: {host}"
    );

    let cases = scenarios(errors, oversize);
    if flag(args, "--list-scenarios") {
        print_list(&cases, errors);
        return Ok(());
    }
    println!("{BANNER}");
    println!("  Syslog 客户端上报脚本");
    println!("{BANNER}");
    println!("  服务器地址:   {host}:{port}");
    println!("  地址族:       {}", if ipv6 { "IPv6" } else { "IPv4" });
    println!("  UDP场景:      {}", enabled(udp));
    println!("  TCP场景:      {}", enabled(tcp));
    println!("  异常场景:     {}", enabled(errors));
    println!("  超长正文长度: {oversize} bytes");
    println!("  Dry Run:      {}", if dry { "yes" } else { "no" });
    println!("{BANNER}");
    print_list(&cases, errors);
    if dry {
        return Ok(());
    }

    transfer_utils::run(async {
        let addr = resolve(host, port, ipv6).await?;
        let sender = Sender { addr, wait };
        let mut sent = 0;
        if udp {
            sent += sender.udp(&cases).await?;
        }
        if tcp {
            sent += sender.framed(&cases).await?;
            sent += sender.boundaries(errors).await?;
        }
        println!("\n{BANNER}");
        println!("  发送动作完成: {sent}");
        println!("  Syslog 协议无应用层响应，请在 NetNexus 的 Syslog 消息日志页查看解析结果。");
        println!("{BANNER}");
        Ok(())
    })
    .context("执行失败")
}
