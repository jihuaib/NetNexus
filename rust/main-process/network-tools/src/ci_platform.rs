//! Replay OS command transcripts without spawning a command or changing a device.
//! The same production backends run on both Unix CI hosts. Only the executable
//! lookup, process I/O and kernel interface indices come from the fixture.
use crate::{network, port, reader};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};

#[allow(dead_code)]
mod linux {
    include!("linux.rs");
}
#[allow(dead_code)]
mod platform {
    include!("macos.rs");
}
#[allow(dead_code)]
mod vlan {
    include!("vlan.rs");
}
#[allow(dead_code)]
mod windows {
    include!("windows.rs");
}

mod command {
    use std::{cell::RefCell, collections::VecDeque};

    #[derive(Default)]
    pub(super) struct Device {
        pub inventory: String,
        pub supported: String,
        pub current_index: u32,
        pub missing_ip: bool,
        pub writes: Vec<Vec<String>>,
        pub results: VecDeque<Result<String, String>>,
    }

    thread_local! {
        static STATE: RefCell<Device> = RefCell::default();
    }

    pub(super) fn with<T>(f: impl FnOnce(&mut Device) -> T) -> T {
        STATE.with_borrow_mut(f)
    }

    pub(super) fn index(_: &str) -> Result<u32, String> {
        with(|d| Ok(d.current_index))
    }

    pub(super) fn utility(name: &str) -> Result<String, String> {
        assert_eq!(name, "ip");
        with(|d| {
            if d.missing_ip {
                Err("iproute2".to_owned())
            } else {
                Ok("/sbin/ip".to_owned())
            }
        })
    }

    pub(super) async fn run(file: &str, args: &[&str]) -> Result<String, String> {
        with(|d| {
            match (file, args) {
                ("/sbin/ip", ["-json", "-details", "address", "show"])
                | ("/sbin/ifconfig", ["-a"]) => return Ok(d.inventory.clone()),
                ("/usr/sbin/networksetup", ["-listdevicesthatsupportVLAN"]) => {
                    return Ok(d.supported.clone())
                }
                ("/sbin/ip" | "/sbin/ifconfig", _) => {}
                _ => {
                    assert!(file.ends_with(r"\WindowsPowerShell\v1.0\powershell.exe"));
                    assert_eq!(
                        &args[..4],
                        &[
                            "-NoLogo",
                            "-NoProfile",
                            "-NonInteractive",
                            "-EncodedCommand"
                        ]
                    );
                }
            }
            d.writes
                .push(args.iter().map(|s| (*s).to_string()).collect());
            d.results
                .pop_front()
                .expect("unexpected write or PowerShell request")
                .map(|s| s.trim_start_matches('\u{feff}').to_owned())
        })
    }
}

use command::with;
fn writes() -> Vec<String> {
    with(|d| {
        std::mem::take(&mut d.writes)
            .iter()
            .map(|args| args.join(" "))
            .collect()
    })
}
fn replies(results: &[Result<&str, &str>]) {
    with(|d| {
        assert!(d.results.is_empty(), "missing command");
        for result in results {
            d.results
                .push_back(result.map(str::to_owned).map_err(str::to_owned));
        }
    });
}

#[tokio::test]
async fn vlan_linux() {
    let parent = json!({"ifname":"eth0","link_type":"ether","addr_info":[]});
    let link = json!({"ifindex":16,"ifname":"eth0.100","link":"eth0","link_type":"ether","operstate":"UP",
        "linkinfo":{"info_kind":"vlan","info_data":{"protocol":"802.1Q","id":100}},
        "addr_info":[{"family":"inet","local":"192.0.2.1","prefixlen":24,"scope":"global"},
            {"family":"inet6","local":"2001:db8::1","prefixlen":64,"scope":"global"},
            {"family":"inet6","local":"fe80::1","prefixlen":64,"scope":"link"}]});
    let mut down = link.clone();
    down["ifname"] = json!("lab");
    down["operstate"] = json!("DOWN");
    down["flags"] = json!(["UP"]);
    down["addr_info"] = json!([]);
    down["linkinfo"]["info_data"] = json!({"id":1,"protocol":"802.1q"});
    let mut qinq = link.clone();
    qinq["ifname"] = json!("s-vlan");
    qinq["linkinfo"]["info_data"] = json!({"id":200,"protocol":"802.1ad"});
    let mut stacked = link.clone();
    stacked["link"] = json!("s-vlan");
    let mut unknown = link.clone();
    unknown["linkinfo"]["info_data"] = json!({"id":300});
    with(|d| {
        d.inventory = json!([{"ifname":"lo","link_type":"loopback"},parent,link,down,qinq,
            {"ifname":"bad#name","link_type":"ether"},stacked,unknown])
        .to_string();
        d.current_index = 16;
    });
    let inv = linux::vlans().await.unwrap();
    assert_eq!(
        json!(inv),
        json!({"parents":["eth0"],"interfaces":[
            {"parent":"eth0","name":"eth0.100","vlanId":100,"isUp":true,"addresses":["192.0.2.1/24","2001:db8::1/64"]},
            {"parent":"eth0","name":"lab","vlanId":1,"isUp":false,"addresses":[]}
        ]})
    );
    with(|d| d.current_index = 42);
    assert!(linux::delete_vlan(&inv.interfaces[0])
        .await
        .unwrap_err()
        .contains("已变更"));
    assert!(writes().is_empty());
    with(|d| d.current_index = 16);
    replies(&[Ok("")]);
    linux::delete_vlan(&inv.interfaces[0]).await.unwrap();
    assert_eq!(writes(), ["link delete dev eth0.100 type vlan"]);

    let request = vlan::Request {
        parent: "eth0",
        vlan_id: 100,
        ipv4: "192.0.2.1/24".into(),
        ipv6: "2001:db8::1/64".into(),
    };
    with(|d| d.inventory = json!([parent]).to_string());
    let empty = linux::vlans().await.unwrap();
    replies(&[Ok(""); 4]);
    assert_eq!(
        linux::create_vlan(&request, &empty).await.unwrap(),
        "eth0.100"
    );
    let add = "link add link eth0 name eth0.100 type vlan protocol 802.1Q id 100";
    assert_eq!(
        writes(),
        [
            add,
            "address add 192.0.2.1/24 dev eth0.100",
            "address add 2001:db8::1/64 dev eth0.100",
            "link set dev eth0.100 up"
        ]
    );
    replies(&[Err("802.1Q")]);
    assert!(linux::create_vlan(&request, &empty)
        .await
        .unwrap_err()
        .contains("802.1Q"));
    assert_eq!(writes(), [add]);

    for change in ["none", "parent", "tag", "index", "protocol"] {
        let mut current = link.clone();
        match change {
            "parent" => current["link"] = json!("other"),
            "tag" => current["linkinfo"]["info_data"]["id"] = json!(200),
            "index" => current["ifindex"] = json!(99),
            "protocol" => current["linkinfo"]["info_data"]["protocol"] = json!("802.1ad"),
            _ => {}
        }
        with(|d| d.inventory = json!([parent, current]).to_string());
        let mut sequence = vec![Ok(""), Err("failed")];
        if change == "none" {
            sequence.push(Ok(""));
        }
        replies(&sequence);
        let error = linux::create_vlan(&request, &empty).await.unwrap_err();
        let mut expected = vec![add, "address add 192.0.2.1/24 dev eth0.100"];
        if change == "none" {
            assert!(error.contains("已移除新建的"));
            expected.push("link delete dev eth0.100 type vlan");
        } else {
            assert!(error.contains("未能回滚"));
        }
        assert_eq!(writes(), expected);
    }
    let usb = "enx001122334455";
    with(|d| {
        d.inventory = json!([{"ifname":usb,"altnames":["nn0.4094"],"link_type":"ether"},
        {"ifname":"nn1.4094","link_type":"ether"}])
        .to_string()
    });
    let inv = linux::vlans().await.unwrap();
    let request = vlan::Request {
        parent: usb,
        vlan_id: 4094,
        ipv4: String::new(),
        ipv6: String::new(),
    };
    replies(&[Ok(""); 2]);
    assert_eq!(
        linux::create_vlan(&request, &inv).await.unwrap(),
        "nn2.4094"
    );
    assert_eq!(
        writes(),
        [
            "link add link enx001122334455 name nn2.4094 type vlan protocol 802.1Q id 4094",
            "link set dev nn2.4094 up"
        ]
    );
    with(|d| d.inventory = "{}".into());
    assert!(linux::vlans().await.is_err());
    with(|d| d.missing_ip = true);
    assert_eq!(linux::vlans().await.err().unwrap(), "iproute2");
}

#[tokio::test]
async fn vlan_interfaces() {
    // The inventory is the original CI fixture, including a link marked UP
    // whose media status is inactive.
    let source = include_str!("../../../../test/ci/vlan_interfaces.js");
    let inventory = source
        .split_once("const inventory = \u{60}")
        .unwrap()
        .1
        .split_once('\u{60}')
        .unwrap()
        .0;
    with(|d| {
        d.inventory = inventory.into();
        d.supported = "en3\nDevice: en4\n".into();
        d.current_index = 12;
    });
    let existing = json!({"name":"vlan0","parent":"en3","vlanId":100});
    assert_eq!(
        vlan::get_vlan_interfaces().await.unwrap(),
        json!({"platform":"darwin","parents":["en3","en4"],
        "interfaces":[{"name":"vlan0","parent":"en3","vlanId":100,"isUp":true,"addresses":["192.0.2.1/25","2001:db8::1/64"]},
        {"name":"vlan1","parent":"en3","vlanId":4094,"isUp":false,"addresses":[]}]})
    );
    let config = json!({"parent":"en4","vlanId":100,"ipv4":"192.0.2.1/24","ipv6":"2001:db8::1/64"});
    for (key, invalid, message) in [
        ("vlanId", json!([0, -1, 4095, "10", 1.1, null]), "VLAN ID"),
        (
            "parent",
            json!(["en0", "vlan1", "", "en3\nexit", "en3;true"]),
            "父接口",
        ),
        (
            "ipv4",
            json!([
                "192.0.2.1/0",
                "192.0.2.1/33",
                "256.0.0.1/24",
                "192.0.2.1/24\nup",
                "::1/32",
                1
            ]),
            "IPv4",
        ),
        (
            "ipv6",
            json!([
                "fe80::1%en4/64",
                "2001:db8::1/129",
                "::2",
                "::1/64/64",
                "192.0.2.1/24"
            ]),
            "IPv6",
        ),
    ] {
        for value in invalid.as_array().unwrap() {
            let mut input = config.clone();
            input[key] = value.clone();
            assert!(vlan::create_vlan_interface(input)
                .await
                .unwrap_err()
                .contains(message));
        }
    }
    assert!(vlan::create_vlan_interface(existing.clone())
        .await
        .unwrap_err()
        .contains("已存在"));
    for (key, value) in [
        ("name", json!("en3")),
        ("parent", json!("en4")),
        ("vlanId", json!(200)),
    ] {
        let mut changed = existing.clone();
        changed[key] = value;
        assert!(vlan::delete_vlan_interface(changed)
            .await
            .unwrap_err()
            .contains("配置已变化"));
    }
    assert!(writes().is_empty());
    replies(&[Ok("vlan3\n"), Ok(""), Ok(""), Ok(""), Ok("")]);
    let mut cfg = config.clone();
    cfg["name"] = json!("en3");
    cfg["ipv6"] = json!(" 2001:db8::1/64 ");
    assert_eq!(
        vlan::create_vlan_interface(cfg).await.unwrap(),
        json!({"name":"vlan3"})
    );
    assert_eq!(
        writes(),
        [
            "vlan create",
            "vlan3 vlan 100 vlandev en4",
            "vlan3 inet 192.0.2.1/24 alias",
            "vlan3 inet6 2001:db8::1/64 alias",
            "vlan3 up"
        ]
    );
    replies(&[Err("failed")]);
    assert!(vlan::create_vlan_interface(config.clone()).await.is_err());
    assert_eq!(writes(), ["vlan create"]);
    replies(&[Ok("vlan3\n"), Ok(""), Ok(""), Err("failed"), Ok("")]);
    assert!(vlan::create_vlan_interface(config).await.is_err());
    assert_eq!(writes().last().unwrap(), "vlan3 destroy");
    replies(&[Ok("")]);
    vlan::delete_vlan_interface(existing).await.unwrap();
    assert_eq!(writes(), ["vlan0 destroy"]);
}

#[tokio::test]
async fn vlan_windows() {
    let parent = "外部 '[$(throw 1)]";
    let target = json!({"parent":parent,"name":"NetNexus-VLAN-20-12345678","vlanId":20,
        "isUp":true,"addresses":["192.0.2.2/24"]});
    let inventory = json!({"parents":[parent],"interfaces":[target]});
    replies(&[
        Ok(&inventory.to_string()),
        Ok("NetNexus-VLAN-30-12345678\r\n"),
        Ok(""),
        Ok("invalid"),
    ]);
    let current = windows::vlans().await.unwrap();
    assert_eq!(json!(current), inventory);
    let config = vlan::Request {
        parent,
        vlan_id: 30,
        ipv4: "192.0.2.1/24".into(),
        ipv6: "2001:db8::1/64".into(),
    };
    assert_eq!(
        windows::create_vlan(&config, &current).await.unwrap(),
        "NetNexus-VLAN-30-12345678"
    );
    windows::delete_vlan(&current.interfaces[0]).await.unwrap();
    assert!(windows::vlans().await.err().unwrap().contains("无法解析"));
    let commands = with(|d| std::mem::take(&mut d.writes));
    let mut scripts = Vec::new();
    for args in commands {
        let bytes = STANDARD.decode(&args[4]).unwrap();
        let (words, rest) = bytes.as_chunks::<2>();
        assert!(rest.is_empty());
        let words = words
            .iter()
            .copied()
            .map(u16::from_le_bytes)
            .collect::<Vec<_>>();
        let script = String::from_utf16(&words).unwrap();
        assert!(!script.contains(parent));
        assert!(!script.contains("New-VMSwitch") && !script.contains("Set-VMSwitch"));
        assert!(
            !script.contains("Set-NetAdapter") && !script.contains("Remove-VMNetworkAdapter -Name")
        );
        let data = script
            .split_once("FromBase64String('")
            .unwrap()
            .1
            .split_once("')")
            .unwrap()
            .0;
        let value: Value = serde_json::from_slice(&STANDARD.decode(data).unwrap()).unwrap();
        scripts.push((script, value));
    }
    let list = &scripts[0].0;
    assert!(list.contains("PSVersion.Major -lt 3") && list.contains("Get-Command Get-VMSwitch"));
    assert!(list.contains("ConvertTo-Json") && !list.contains(" -notin "));
    for verb in [
        "Add-VMNetworkAdapter",
        "Remove-VMNetworkAdapter",
        "Set-VMNetworkAdapterVlan",
    ] {
        assert!(!list.contains(verb));
    }
    let create = &scripts[1].0;
    assert!(create.contains("Add-VMNetworkAdapter -ManagementOS"));
    assert!(create.contains("Set-VMNetworkAdapterVlan -VMNetworkAdapter $created -Access"));
    assert!(create.contains("Remove-VMNetworkAdapter -VMNetworkAdapter $created"));
    assert!(scripts[2]
        .0
        .contains("Remove-VMNetworkAdapter -VMNetworkAdapter $matching[0]"));
    for (script, _) in &scripts[1..3] {
        assert!(script.contains("WindowsBuiltInRole]::Administrator"));
    }
    assert_eq!(
        scripts[1].1,
        json!({"action":"create","parent":parent,"vlanId":30,"ipv4":"192.0.2.1/24","ipv6":"2001:db8::1/64"})
    );
    assert_eq!(
        scripts[2].1,
        json!({"action":"delete","parent":parent,"vlanId":20,"name":"NetNexus-VLAN-20-12345678"})
    );
}
