//! End-to-end tests of the user-facing commands: a `dseg daemon` on the
//! simulated STM32F407 board, driven by `dseg call`, `dseg schema` and `dseg mcp` as
//! separate processes, the way a person or an agent runs them.

#![cfg(unix)]

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const DSEG: &str = env!("CARGO_BIN_EXE_dseg");

/// A daemon on the simulated demo target, stopped when dropped.
struct Daemon {
    child: Child,
    dir: PathBuf,
    socket: PathBuf,
}

impl Daemon {
    fn start(name: &str) -> Daemon {
        Self::start_with(name, &["--sim"])
    }

    fn start_with(name: &str, args: &[&str]) -> Daemon {
        let dir = std::env::temp_dir().join(format!("dseg-cli-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("dsegd.sock");
        let child = Command::new(DSEG)
            .args(["daemon", "--no-usb", "--endpoint"])
            .arg(&socket)
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let started = Instant::now();
        while !socket.exists() {
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "the daemon did not start listening"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        Daemon { child, dir, socket }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(DSEG);
        command.env("DSEG_ENDPOINT", &self.socket);
        command
    }

    /// Runs `dseg call <method> <params> --json` and returns the exit status
    /// and the parsed answer, or the error object on failure.
    fn call(&self, method: &str, params: Value) -> (bool, Value) {
        let out = self
            .command()
            .args(["call", method, &params.to_string(), "--json"])
            .output()
            .unwrap();
        (out.status.success(), parse(&out))
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        // SIGTERM lets the daemon close its sessions and remove its files; kill it only
        // if it does not exit.
        // SAFETY: sending a signal to a child process this test started.
        unsafe {
            libc::kill(self.child.id() as libc::pid_t, libc::SIGTERM);
        }
        let started = Instant::now();
        while self.child.try_wait().ok().flatten().is_none() {
            if started.elapsed() > Duration::from_secs(10) {
                let _ = self.child.kill();
                let _ = self.child.wait();
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn parse(out: &Output) -> Value {
    let text = if out.stdout.is_empty() {
        &out.stderr
    } else {
        &out.stdout
    };
    serde_json::from_slice(text).unwrap_or_else(|e| {
        panic!(
            "not JSON ({e}): {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    })
}

#[test]
fn call_reports_answers_errors_and_confirmations_as_json() {
    let daemon = Daemon::start("call");

    let (ok, probes) = daemon.call("probe.list", json!({}));
    assert!(ok, "{probes}");
    assert_eq!(probes["probes"][0]["probe"], "probe:sim-0");

    let (ok, opened) = daemon.call("session.open", json!({}));
    assert!(ok, "{opened}");
    assert_eq!(opened["session"], "ses:1");

    let (ok, halted) = daemon.call("core.halt", json!({}));
    assert!(ok, "{halted}");
    assert_eq!(halted["state"]["run"], "halted");

    // A failed call exits non-zero and prints the error with its hint.
    let (ok, error) = daemon.call("core.halt", json!({"core": 3}));
    assert!(!ok);
    assert_eq!(error["error"]["kind"], "invalid_params");
    assert!(error["error"]["hint"].as_str().unwrap().contains("core"));

    let (ok, error) = daemon.call("no.such.method", json!({}));
    assert!(!ok);
    assert_eq!(error["error"]["kind"], "method_not_found");

    // Writing the guarded option bytes waits for a person's confirmation,
    // which `dseg confirm` refuses to give without a terminal.
    let (ok, error) = daemon.call("mem.write", json!({"address": "0x1fffc000", "hex": "a5"}));
    assert!(!ok);
    assert_eq!(error["error"]["kind"], "confirmation_required");
    let confirmation = error["error"]["details"]["confirmation"]
        .as_str()
        .unwrap()
        .to_owned();
    let out = daemon
        .command()
        .args(["confirm", &confirmation])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("interactive terminal"));

    // Parameters can come from stdin.
    let mut child = daemon
        .command()
        .args(["call", "mem.read", "-", "--json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(br#"{"address": "0x20000400", "length": 10}"#)
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let read = parse(&out);
    assert!(
        read["data"].as_str().unwrap().contains("SEGGER RTT"),
        "{read}"
    );

    let (ok, closed) = daemon.call("session.close", json!({}));
    assert!(ok, "{closed}");
}

#[test]
fn schema_lists_every_method_and_describes_one() {
    let daemon = Daemon::start("schema");
    let out = daemon
        .command()
        .args(["schema", "--list"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let list = String::from_utf8(out.stdout).unwrap();
    assert_eq!(list.lines().count(), dseg_api_method_count(&daemon));
    assert!(list.contains("core.run_until"));

    let out = daemon
        .command()
        .args(["schema", "--method", "core.run_until"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let schema = parse(&out);
    assert_eq!(schema["name"], "core.run_until");
    assert!(schema["params"]["properties"]["until"].is_object());
}

fn dseg_api_method_count(daemon: &Daemon) -> usize {
    let (ok, described) = daemon.call("api.describe", json!({}));
    assert!(ok, "{described}");
    described["methods"].as_array().unwrap().len()
}

#[test]
fn mcp_serves_tools_that_reach_the_daemon() {
    let daemon = Daemon::start("mcp");
    let mut child = daemon
        .command()
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut ask = |id: u64, method: &str, params: Value| -> Value {
        let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        writeln!(stdin, "{request}").unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        let answer: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(answer["id"], id, "{answer}");
        answer
    };

    let init = ask(
        1,
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "test-agent", "version": "0"}
        }),
    );
    assert!(init["result"]["instructions"].is_string(), "{init}");

    let tools = ask(2, "tools/list", json!({}));
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(names.contains(&"run_until"), "{names:?}");

    let opened = ask(
        3,
        "tools/call",
        json!({"name": "session_open", "arguments": {}}),
    );
    assert_ne!(opened["result"]["isError"], true, "{opened}");

    // The demo firmware logs motor telemetry over RTT; waiting for it
    // through MCP exercises a long call end to end.
    let ran = ask(
        4,
        "tools/call",
        json!({
            "name": "run_until",
            "arguments": {"until": [{"rtt": {"match": "rpm=", "halt": true}}], "timeout_ms": 5000}
        }),
    );
    assert_ne!(ran["result"]["isError"], true, "{ran}");
    let text = ran["result"]["content"][0]["text"].as_str().unwrap();
    let outcome: Value = serde_json::from_str(text).unwrap();
    assert_eq!(outcome["stopped_by"], "rtt", "{outcome}");
    assert_eq!(outcome["state"]["run"], "halted");
    // The agent holds the lease now, and is not told about itself.
    assert!(outcome["state"].get("controlled_by").is_none(), "{outcome}");
    let (ok, status) = daemon.call("lease.status", json!({}));
    assert!(ok, "{status}");
    assert_eq!(status["holder"], "test-agent (agent)");

    drop(stdin);
    let _ = child.wait();
    assert!(Path::new(&daemon.socket).exists());
}

/// A copy of `dseg` in a folder of its own, and the debug servers its commands start there.
struct Installed {
    dir: PathBuf,
}

impl Installed {
    fn new(name: &str) -> Installed {
        let dir = std::env::temp_dir().join(format!("dseg-cli-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let installed = Installed { dir };
        installed.install();
        installed
    }

    fn program(&self) -> PathBuf {
        self.dir.join("dseg")
    }

    fn socket(&self) -> PathBuf {
        self.dir.join("dsegd.sock")
    }

    /// Puts a new copy of `dseg` in place of the one there, as an installer does.
    fn install(&self) {
        let new = self.dir.join("dseg.new");
        std::fs::copy(DSEG, &new).unwrap();
        // The copy may have the original's modification time; an update has its own.
        std::fs::File::options()
            .write(true)
            .open(&new)
            .unwrap()
            .set_modified(std::time::SystemTime::now())
            .unwrap();
        std::fs::rename(&new, self.program()).unwrap();
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(self.program())
            .env("DSEG_ENDPOINT", self.socket())
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    /// Whether the debug server that answers runs an older program than the installed one,
    /// and what `dseg call` said beside its answer.
    fn outdated(&self) -> (bool, String) {
        let out = self.run(&["call", "api.describe", "--json"]);
        let about = parse(&out);
        assert!(out.status.success(), "{about}");
        (
            about["outdated"] == true,
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }
}

impl Drop for Installed {
    fn drop(&mut self) {
        let _ = self.run(&["daemon", "--stop"]);
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn updating_dseg_replaces_the_debug_server_left_running_once_nothing_uses_it() {
    let dseg = Installed::new("update");
    let (outdated, said) = dseg.outdated();
    assert!(!outdated && said.is_empty(), "{said}");
    // Nothing changed, so the server stays.
    let (outdated, said) = dseg.outdated();
    assert!(!outdated && said.is_empty(), "{said}");

    // A program connected to the old server, such as the app, keeps it running.
    let app = std::os::unix::net::UnixStream::connect(dseg.socket()).unwrap();
    dseg.install();
    let (outdated, said) = dseg.outdated();
    assert!(outdated, "{said}");
    assert!(
        said.contains("one other connected client") && said.contains("dseg daemon --stop"),
        "{said}"
    );
    let out = dseg.run(&["daemon", "--stop"]);
    assert!(!out.status.success(), "{out:?}");

    drop(app);
    let started = Instant::now();
    let said = loop {
        let (outdated, said) = dseg.outdated();
        if !outdated {
            break said;
        }
        // The server notices the closed connection a moment later.
        assert!(started.elapsed() < Duration::from_secs(10), "{said}");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(said.contains("stopped a debug server"), "{said}");

    let out = dseg.run(&["daemon", "--stop"]);
    assert!(out.status.success(), "{out:?}");
    assert!(!dseg.socket().exists());
    let out = dseg.run(&["call", "api.describe", "--no-start"]);
    assert!(!out.status.success(), "the server is gone: {out:?}");
}

#[test]
fn a_debug_server_started_by_hand_is_not_replaced() {
    let dseg = Installed::new("by-hand");
    let mut child = Command::new(dseg.program())
        .args(["daemon", "--no-usb", "--endpoint"])
        .arg(dseg.socket())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let started = Instant::now();
    while !dseg.socket().exists() {
        assert!(started.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(20));
    }
    dseg.install();
    let (outdated, said) = dseg.outdated();
    assert!(outdated && said.contains("started by hand"), "{said}");
    let out = dseg.run(&["daemon", "--stop"]);
    assert!(out.status.success(), "{out:?}");
    assert!(child.wait().unwrap().success());
}

/// `bytes` as Intel HEX at `address`.
fn intel_hex(address: u32, bytes: &[u8]) -> String {
    let record = |kind: u8, address: u32, data: &[u8]| {
        let mut record = vec![data.len() as u8, (address >> 8) as u8, address as u8, kind];
        record.extend_from_slice(data);
        let sum = record.iter().fold(0u8, |a, b| a.wrapping_add(*b));
        record.push(sum.wrapping_neg());
        let hex: String = record.iter().map(|b| format!("{b:02X}")).collect();
        format!(":{hex}\n")
    };
    let mut text = record(4, 0, &((address >> 16) as u16).to_be_bytes());
    for (i, line) in bytes.chunks(16).enumerate() {
        text += &record(0, (address & 0xFFFF) + i as u32 * 16, line);
    }
    text + &record(1, 0, &[])
}

/// What `mem.read` returns for `bytes`.
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn read_hex(daemon: &Daemon, address: u32, length: usize) -> String {
    let (ok, answer) = daemon.call(
        "mem.read",
        json!({"address": address, "length": length, "format": "hex"}),
    );
    assert!(ok, "{answer}");
    answer["data"].as_str().unwrap().to_owned()
}

#[test]
fn flash_programs_a_file_and_leaves_no_session_behind() {
    let daemon = Daemon::start_with("flash", &["--sim", "imxrt1060"]);
    let boot: Vec<u8> = (0..600u32).map(|i| i as u8).collect();
    let file = daemon.dir.join("boot.bin");
    std::fs::write(&file, &boot).unwrap();
    let flash = |args: &[&str]| {
        let out = daemon
            .command()
            .arg("flash")
            .arg(&file)
            .args(args)
            .output()
            .unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    let sessions = || daemon.call("session.list", json!({})).1["sessions"].clone();

    let (ok, out, err) = flash(&[
        "--base-address",
        "0x60000000",
        "--chip",
        "MIMXRT1062CVL5B",
        "--then",
        "halt",
    ]);
    assert!(ok, "{out}{err}");
    assert!(
        out.contains("Flashed boot.bin") && out.contains("verified"),
        "{out}"
    );
    assert_eq!(sessions(), json!([]));

    // The core is still halted, and a session that was open already stays open.
    let (ok, opened) = daemon.call("session.open", json!({}));
    assert!(ok, "{opened}");
    assert_eq!(opened["state"]["run"], "halted", "{opened}");
    assert_eq!(read_hex(&daemon, 0x6000_0000, 600), hex(&boot));
    let (ok, out, err) = flash(&["--base-address", "0x60020000", "--erase"]);
    assert!(ok, "{out}{err}");
    assert!(out.contains("Erased all of flash"), "{out}");
    assert_eq!(sessions().as_array().unwrap().len(), 1);
    assert!(daemon.call("session.close", json!({})).0);

    let (ok, _, err) = flash(&[]);
    assert!(!ok);
    assert!(err.contains("raw binary"), "{err}");
    let (ok, _, err) = flash(&["--base-address", "0x61000000"]);
    assert!(!ok);
    assert!(err.contains("ends at 0x60ffffff"), "{err}");
    assert_eq!(sessions(), json!([]));
}

#[test]
fn flash_waits_for_a_confirmation_it_needs() {
    use dseg_api::ClientKind;
    use dseg_api::rpc::Endpoint;

    let daemon = Daemon::start_with("confirm", &["--sim", "imxrt1060", "--confirm-writes"]);
    let file = daemon.dir.join("app.bin");
    std::fs::write(&file, [0x5A; 64]).unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    for refuse in [false, true] {
        let child = daemon
            .command()
            .arg("flash")
            .arg(&file)
            .args(["--base-address", "0x60020000"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        runtime.block_on(async {
            let endpoint = Endpoint::parse(&daemon.socket.to_string_lossy());
            let person = endpoint.connect().await.unwrap();
            person.hello("someone", ClientKind::Person).await.unwrap();
            let started = Instant::now();
            loop {
                let list = person.request("confirm.list", json!({})).await.unwrap();
                if let Some(asked) = list["pending"].get(0) {
                    let prompt = asked["prompt"].as_str().unwrap();
                    assert!(prompt.contains("app.bin"), "{prompt}");
                    let answer = json!({"confirmation": asked["confirmation"], "refuse": refuse});
                    person.request("confirm.grant", answer).await.unwrap();
                    break;
                }
                assert!(started.elapsed() < Duration::from_secs(20), "never asked");
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.success(), !refuse, "{out:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("dseg confirm cfm:"), "{err}");
        assert_eq!(err.contains("refused"), refuse, "{err}");
    }
}

/// Runs the west runner with a stand-in for the parts of Zephyr's `runners.core` it uses:
/// `west.py COMMAND BUILD_DIR [RUNNER ARGUMENTS]`.
const WEST: &str = r#"
import argparse, collections, importlib.util, shutil, subprocess, sys, types
from enum import Enum

core = types.ModuleType('runners.core')
core.FileType = Enum('FileType', 'OTHER HEX BIN ELF')

class RunnerCaps:
    def __init__(self, **caps):
        self.__dict__.update(caps)

class ZephyrBinaryRunner:
    build_conf = None
    def __init__(self, cfg):
        self.cfg = cfg
    require = staticmethod(shutil.which)
    flash_address_from_build_conf = staticmethod(lambda conf: 0x60020000)
    def ensure_output(self, kind):
        open(getattr(self.cfg, f'{kind}_file')).close()
    def check_call(self, cmd):
        subprocess.check_call(cmd)
    run_client = check_call
    def run_server_and_client(self, server, client):
        server = subprocess.Popen(server)
        try:
            self.check_call(client)
        finally:
            server.terminate()
            server.wait()

core.RunnerCaps = RunnerCaps
core.ZephyrBinaryRunner = ZephyrBinaryRunner
sys.modules['runners'] = types.ModuleType('runners')
sys.modules['runners.core'] = core
runner, command, build, *rest = sys.argv[1:]
spec = importlib.util.spec_from_file_location('dseg_runner', runner)
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)
cls = module.DsegBinaryRunner

parser = argparse.ArgumentParser()
parser.add_argument('--dev-id')
parser.add_argument('--file')
parser.add_argument('--dt-flash', type=lambda v: v == 'y')
parser.add_argument('--erase', action='store_true', default=None)
parser.add_argument('--reset', action=argparse.BooleanOptionalAction)
parser.add_argument('--tool-opt', action='append', default=[])
cls.do_add_parser(parser)
args = parser.parse_args(rest)
Config = collections.namedtuple('Config', 'elf_file hex_file bin_file file file_type gdb')
kind = core.FileType.BIN if (args.file or '').endswith('.bin') else core.FileType.OTHER
cfg = Config(f'{build}/zephyr.elf', f'{build}/zephyr.signed.hex', f'{build}/zephyr.signed.bin',
             args.file, kind, f'{build}/gdb')
assert command in cls.capabilities().commands
cls.do_create(cfg, args).do_run(command)
"#;

#[test]
fn the_west_runner_drives_dseg() {
    use std::os::unix::fs::PermissionsExt;

    let daemon = Daemon::start_with("west", &["--sim", "imxrt1060"]);
    let west_py = daemon.dir.join("west.py");
    std::fs::write(&west_py, WEST).unwrap();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../dseg-sym/tests/fixture");
    std::fs::copy(fixtures.join("firmware.elf"), daemon.dir.join("zephyr.elf")).unwrap();
    let signed: Vec<u8> = (0..300u32).map(|i| (i * 7) as u8).collect();
    std::fs::write(
        daemon.dir.join("zephyr.signed.hex"),
        intel_hex(0x6002_0000, &signed),
    )
    .unwrap();
    let other = daemon.dir.join("other.bin");
    std::fs::write(&other, [0xA5; 32]).unwrap();
    // Stands in for GDB: waits for the server and notes what it was asked to do.
    let gdb = daemon.dir.join("gdb");
    std::fs::write(
        &gdb,
        "#!/usr/bin/env python3\n\
         import re, socket, sys, time\n\
         target = next(a for a in sys.argv if a.startswith('target '))\n\
         host, port = re.search(r'(\\w+):(\\d+)$', target).groups()\n\
         for _ in range(200):\n\
         \x20   try:\n\
         \x20       socket.create_connection((host, int(port))).close()\n\
         \x20       break\n\
         \x20   except OSError:\n\
         \x20       time.sleep(0.05)\n\
         else:\n\
         \x20   sys.exit('nothing listens on ' + port)\n\
         print('GDB', *sys.argv[2:])\n",
    )
    .unwrap();
    std::fs::set_permissions(&gdb, PermissionsExt::from_mode(0o755)).unwrap();
    let runner = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../zephyr/dseg_runner.py");
    let west = |command: &str, args: &[&str]| {
        let out = Command::new("python3")
            .arg(&west_py)
            .arg(&runner)
            .arg(command)
            .arg(&daemon.dir)
            .args(["--dseg", DSEG, "--chip", "MIMXRT1062CVL5B", "--dt-flash=y"])
            .args(args)
            .env("DSEG_ENDPOINT", &daemon.socket)
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .output()
            .expect("this test needs python3");
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        (out.status.success(), text)
    };

    let (ok, out) = west("flash", &["--speed", "4000", "--connect-under-reset"]);
    assert!(ok, "{out}");
    assert!(
        out.contains("Flashed zephyr.signed.hex") && out.contains("running"),
        "{out}"
    );
    let (ok, out) = west(
        "flash",
        &["--file", other.to_str().unwrap(), "--erase", "--no-reset"],
    );
    assert!(ok, "{out}");
    assert!(
        out.contains("Erased all") && out.contains("Flashed other.bin"),
        "{out}"
    );
    assert!(
        out.contains("halted where the flash loader left it"),
        "{out}"
    );

    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
        .to_string();
    let (ok, out) = west("debug", &["--gdb-port", &port]);
    assert!(ok, "{out}");
    assert!(out.contains("Flashed zephyr.signed.hex"), "{out}");
    assert!(
        out.contains(&format!(
            "GDB -ex target extended-remote localhost:{port} -ex monitor reset halt"
        )),
        "{out}"
    );
    let (ok, out) = west("attach", &["--gdb-port", &port]);
    assert!(ok, "{out}");
    assert!(
        !out.contains("Flashed") && !out.contains("reset halt"),
        "{out}"
    );

    let (ok, out) = west("flash", &["--dev-id", "probe:nope"]);
    assert!(!ok);
    assert!(out.contains("no probe with id `nope`"), "{out}");
}
