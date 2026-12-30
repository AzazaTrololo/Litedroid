use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::{fs, io};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use futures_util::{SinkExt, StreamExt};
use litedroid_api::{Setup, router, serve, token};
use litedroid_core::{
    Battery, Change, Exit, Frame, Input, Limits, Manager, Proxy, ProxyError, Site, Touch,
};
use litedroid_engine::{
    Attached, Device, Engine, EngineError, Files, Hardware, Launch, Output, ProcessRef, Usage,
};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tower::ServiceExt;

const TOKEN: &str = "secret";

#[derive(Default)]
struct Seen {
    alive: Mutex<HashSet<u32>>,
    /// Names in the order they were launched.
    launched: Mutex<Vec<String>>,
    changes: Mutex<Vec<Change>>,
    inputs: Mutex<Vec<Input>>,
    installed: Mutex<Vec<Vec<u8>>>,
    saved_at: AtomicU64,
    slow_stop: AtomicBool,
    slow_boot: AtomicBool,
    broken: AtomicBool,
    slow_copy: AtomicBool,
    no_network: AtomicBool,
    no_adapters: AtomicBool,
    /// Those there are besides the first one.
    more_adapters: AtomicU32,
    /// What the installer was asked for.
    installs: Mutex<Vec<u8>>,
    slow_install: AtomicBool,
    not_allowed: AtomicBool,
    /// Send big pictures without a pause.
    flood: AtomicBool,
}

struct Fake(Arc<Seen>);

impl Engine for Fake {
    fn define(&self, avd_home: &Path, _: &str, _: &Hardware) -> Result<(), EngineError> {
        fs::create_dir_all(avd_home).unwrap();
        Ok(())
    }
    fn furnish(&self, _: &Files, _: u32) -> Result<(), EngineError> {
        Ok(())
    }
    fn launch(&self, launch: &Launch) -> Result<ProcessRef, EngineError> {
        self.0.alive.lock().unwrap().insert(launch.port.into());
        self.0.launched.lock().unwrap().push(launch.name.clone());
        Ok(ProcessRef { pid: launch.port.into(), created: 7 })
    }
    fn connect(&self, _: &Launch, _: ProcessRef) -> Result<(), EngineError> {
        Ok(())
    }
    fn copy(&self, _: &Files, _: &Files) -> Result<(), EngineError> {
        assert!(!self.0.broken.load(Ordering::Relaxed), "a mistake in the program");
        // Not for ever: a failed test would wait for it and never tell.
        for _ in 0..1000 {
            if !self.0.slow_copy.load(Ordering::Relaxed) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }
    fn is_alive(&self, process: ProcessRef) -> bool {
        self.0.alive.lock().unwrap().contains(&process.pid)
    }
    fn usage(&self, processes: &[ProcessRef]) -> Vec<Option<Usage>> {
        vec![Some(Usage { cpu: Duration::from_secs(1), ram_mb: 1500 }); processes.len()]
    }
    fn give_back(&self, _: ProcessRef) {}
    fn is_booted(&self, _: u16) -> bool {
        !self.0.slow_boot.load(Ordering::Relaxed)
    }
    fn is_online(&self, _: u16) -> bool {
        true
    }
    fn guest_load(&self, _: u16) -> Option<f64> {
        Some(0.0)
    }
    fn install(&self, _: u16, apk: &Path) -> Result<(), EngineError> {
        self.0.installed.lock().unwrap().push(fs::read(apk).unwrap());
        Ok(())
    }
    fn shell(&self, _: u16, command: &str) -> Result<Output, EngineError> {
        Ok(Output { code: 3, text: command.to_uppercase() })
    }
    fn adjust(&self, _: u16, change: &Change) -> Result<(), EngineError> {
        change.check()?;
        if self.0.no_network.load(Ordering::Relaxed) && matches!(change, Change::Network(_)) {
            return Err(EngineError::Refused("did not connect".into()));
        }
        self.0.changes.lock().unwrap().push(change.clone());
        Ok(())
    }
    fn watch(
        &self,
        port: u16,
        side: u32,
        each: &mut dyn FnMut(Option<Frame>) -> bool,
    ) -> Result<(), EngineError> {
        let flood = self.0.flood.load(Ordering::Relaxed);
        let height = if flood { 1000 } else { 1 };
        let pixels = vec![9; (side * height * 3) as usize];
        let frame = Frame { width: side, height, rotation: 0, pixels };
        let mut next = Some(frame.clone());
        while self.0.alive.lock().unwrap().contains(&port.into()) && each(next.take()) {
            next = flood.then(|| frame.clone());
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }
    fn screenshot(&self, _: u16, side: u32) -> Result<Frame, EngineError> {
        let width = if side == 0 { 1000 } else { side };
        Ok(Frame { width, height: 1, rotation: 0, pixels: vec![1; width as usize * 3] })
    }
    fn input(&self, _: u16, input: &Input) -> Result<(), EngineError> {
        std::thread::sleep(Duration::from_millis(20));
        self.0.inputs.lock().unwrap().push(input.clone());
        Ok(())
    }
    fn request_stop(&self, port: u16) -> Result<bool, EngineError> {
        while self.0.slow_stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(5));
        }
        self.0.alive.lock().unwrap().remove(&port.into());
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
        self.0.saved_at.store(now, Ordering::Relaxed);
        Ok(true)
    }
    fn kill(&self, process: ProcessRef) -> Result<(), EngineError> {
        self.0.alive.lock().unwrap().remove(&process.pid);
        Ok(())
    }
    fn end_abandoned(&self, _: &Path) {}
    fn port_is_free(&self, port: u16) -> bool {
        !self.0.alive.lock().unwrap().contains(&port.into())
    }
    fn saved_at(&self, _: &Files) -> Option<u64> {
        Some(self.0.saved_at.load(Ordering::Relaxed))
    }
    fn look(&self, _: &Proxy) -> Result<Exit, ProxyError> {
        if self.0.no_network.load(Ordering::Relaxed) {
            return Err(ProxyError::Login);
        }
        let place = Some(Site {
            country: "AT".into(),
            city: "Vienna".into(),
            timezone: "Europe/Vienna".into(),
            latitude: 48.2,
            longitude: 16.4,
        });
        let dns = "https://dns.google/dns-query".into();
        Ok(Exit { ip: "203.0.113.7".parse().unwrap(), changing: false, place, dns })
    }
    fn adapters(&self) -> Vec<u8> {
        if self.0.no_adapters.load(Ordering::Relaxed) {
            return vec![];
        }
        (1..=1 + self.0.more_adapters.load(Ordering::Relaxed) as u8).collect()
    }
    fn is_adapter_free(&self, _: u8) -> bool {
        true
    }
    fn devices(&self) -> Result<Vec<Device>, EngineError> {
        let device =
            |serial: &str, state| Device { serial: serial.into(), model: "Pixel 8".into(), state };
        Ok(vec![device("10.0.0.7:5555", Attached::Ready), device("B2", Attached::Unauthorized)])
    }
    fn ask(&self, device: &str, _: &str) -> Result<String, EngineError> {
        assert_eq!(device, "10.0.0.7:5555");
        Ok("ro.product.manufacturer=Google\nro.product.brand=google\nro.product.model=Pixel 8\n\
            ro.product.name=shiba\nro.product.device=shiba\nro.build.version.sdk=36\n\
            Physical size: 1080x2400\nPhysical density: 420\n"
            .into())
    }
    fn free_ram_mb(&self) -> u64 {
        20_000
    }
    fn total_ram_mb(&self) -> u64 {
        32_000
    }
    fn free_disk_mb(&self, _: &Path) -> io::Result<u64> {
        Ok(80_000)
    }
    fn used_disk_mb(&self, _: &Path) -> u64 {
        2_300
    }
}

static PLAYERS: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct Lab {
    root: PathBuf,
    seen: Arc<Seen>,
    api: Router,
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn setup() -> (PathBuf, Arc<Seen>, Setup<Fake>) {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!("litedroid-api-{}-{id}", std::process::id()));
    let (sdk, data) = (root.join("sdk"), root.join("data"));
    let image = sdk.join("system-images/android-37.2/google_apis/x86_64");
    fs::create_dir_all(&image).unwrap();
    fs::write(image.join("system.img"), "").unwrap();
    fs::write(image.join("ramdisk.img"), "STOCK").unwrap();
    fs::write(image.join("build.prop"), "ro.system.build.fingerprint=a/b/c:17/X/1:user/k\n")
        .unwrap();
    let seen = Arc::new(Seen::default());
    let limits = Limits {
        poll: Duration::from_millis(5),
        lock: Duration::from_millis(30),
        at_once: 1,
        ..Limits::default()
    };
    let manager = Manager::new(Fake(seen.clone()), sdk.clone(), data.clone()).with_limits(limits);
    let player = |name: &str| {
        PLAYERS.lock().unwrap().push(name.to_string());
        Ok(())
    };
    let page = Some("<p>page</p>");
    let asked = seen.clone();
    let installer = Box::new(move |count: u8| {
        asked.installs.lock().unwrap().push(count);
        for _ in 0..1000 {
            if !asked.slow_install.load(Ordering::Relaxed) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        if asked.not_allowed.load(Ordering::Relaxed) {
            return Err(io::Error::other("not allowed"));
        }
        asked.more_adapters.store(u32::from(count) - 1, Ordering::Relaxed);
        Ok(())
    });
    let token = TOKEN.into();
    let setup = Setup { manager, sdk, data, token, page, player, installer, offer_adapters: false };
    (root, seen, setup)
}

fn lab() -> Lab {
    let (root, seen, setup) = setup();
    Lab { root, seen, api: router(setup) }
}

impl Lab {
    async fn send(&self, method: &str, path: &str, body: impl Into<Body>) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("authorization", format!("Bearer {TOKEN}"))
            .body(body.into())
            .unwrap();
        let response = self.api.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or_else(|_| json!(bytes.to_vec())))
    }

    /// The first `count` things done to phones, waiting until there are so many.
    async fn events(&self, count: usize) -> Vec<Value> {
        for _ in 0..400 {
            let events = self.send("GET", "/v1/events", "").await.1["events"].clone();
            if events.as_array().unwrap().len() >= count {
                return events.as_array().unwrap().clone();
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("no {count} events");
    }

    /// A phone called `name`, running.
    async fn phone(&self, name: &str) {
        let wanted = json!({ "name": name, "profile": "pixel8" }).to_string();
        assert_eq!(self.send("POST", "/v1/phones", wanted).await.0, StatusCode::OK);
        let start = self.send("POST", &format!("/v1/phones/{name}/start"), "").await;
        assert_eq!(start.0, StatusCode::OK, "{}", start.1);
        self.seen.changes.lock().unwrap().clear();
    }
}

#[tokio::test]
async fn nothing_works_without_the_token() {
    let lab = lab();
    for (path, given) in [
        ("/v1/phones", None),
        ("/v1/phones", Some("Bearer wrong!")),
        ("/v1/phones", Some("Bearer ")),
        ("/v1/phones", Some("secret")),
        ("/v1/phones?token=secret", None),
        ("/v1/phones/t1/live", None),
        ("/v1/nothing", None),
    ] {
        let mut request = Request::builder().uri(path);
        if let Some(given) = given {
            request = request.header("authorization", given);
        }
        let response = lab.api.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{path} {given:?}");
    }
    let page = Request::builder().uri("/").body(Body::empty()).unwrap();
    let page = lab.api.clone().oneshot(page).await.unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    assert!(page.headers()["content-security-policy"].to_str().unwrap().contains("default-src"));
}

#[tokio::test]
async fn a_phone_lives_through_the_api() {
    let lab = lab();
    let (status, phone) =
        lab.send("POST", "/v1/phones", r#"{"name":"t1","profile":"galaxy-s24"}"#).await;
    assert_eq!(status, StatusCode::OK, "{phone}");
    assert_eq!((&phone["state"], &phone["model"]), (&json!("stopped"), &json!("SM-S921B")));
    assert_eq!((&phone["width"], &phone["height"]), (&json!(1080), &json!(2340)));
    assert_eq!(phone["warnings"], json!([]));

    let how = r#"{"cold":true,"root":true}"#;
    let (_, started) = lab.send("POST", "/v1/phones/t1/start", how).await;
    assert_eq!(started["recovered"], false);
    let (_, phones) = lab.send("GET", "/v1/phones", "").await;
    assert_eq!(phones[0]["settings"]["root"], true);
    assert_eq!((&phones[0]["state"], &phones[0]["port"]), (&json!("running"), &started["port"]));

    let (_, output) = lab.send("POST", "/v1/phones/t1/shell", r#"{"command":"id"}"#).await;
    assert_eq!(output, json!({ "code": 3, "output": "ID" }));
    let (_, png) = lab.send("GET", "/v1/phones/t1/screen.png", "").await;
    assert_eq!(png.as_array().unwrap()[1..4], [80, 78, 71], "it must begin like a PNG file");
    assert_eq!(lab.send("DELETE", "/v1/phones/t1", "").await.0, StatusCode::CONFLICT);
    assert_eq!(lab.send("POST", "/v1/phones/t1/stop", "").await.1["stopped"], true);
    assert_eq!(lab.send("DELETE", "/v1/phones/t1", "").await.0, StatusCode::OK);
    assert_eq!(lab.send("GET", "/v1/phones", "").await.1, json!([]));
}

#[tokio::test]
async fn mistakes_are_explained_with_fitting_codes() {
    let lab = lab();
    lab.phone("t1").await;
    for (method, path, body, code, hint) in [
        ("POST", "/v1/phones", r#"{"name":"T 1","profile":"pixel8"}"#, 400, "name"),
        ("POST", "/v1/phones", r#"{"name":"a","profile":"nokia"}"#, 400, "nokia"),
        ("POST", "/v1/phones", r#"{"name":"a","profile":"pixel8","cores":64}"#, 400, "64"),
        ("POST", "/v1/phones", r#"{"name":"a","profile":"pixel8","number":"12"}"#, 400, "digits"),
        ("POST", "/v1/phones", r#"{"name":"t1","profile":"pixel8"}"#, 409, "exists"),
        ("POST", "/v1/phones/ghost/start", "", 404, "ghost"),
        ("POST", "/v1/phones/t1/start", "", 409, "running"),
        ("POST", "/v1/phones/t1/start", r#"{"warm":true}"#, 400, "warm"),
        ("PATCH", "/v1/phones/t1/settings", "{}", 400, "nothing"),
        ("PATCH", "/v1/phones/t1/settings", r#"{"network":"6g"}"#, 400, "6g"),
        ("PATCH", "/v1/phones/t1/settings", "not json", 400, "expected"),
        ("PUT", "/v1/phones/t1/route", "<gpx/>", 400, "route"),
        ("PUT", "/v1/phones/t1/camera?name=a.exe", "x", 400, "jpg"),
        ("PUT", "/v1/phones/t1/camera?name=../../a", "x", 400, "end like"),
        ("PUT", "/v1/phones/t1/camera", "x", 400, "name"),
        ("GET", "/v1/nothing", "", 404, "request"),
        ("PUT", "/v1/phones", "", 405, "method"),
        ("POST", "/v1/phones", r#"{"name":"a","profile":"pixel8","android":14}"#, 409, "14"),
    ] {
        let (status, answer) = lab.send(method, path, body).await;
        let text = answer["error"].as_str().unwrap_or_default();
        assert_eq!(status.as_u16(), code, "{method} {path} {body}: {answer}");
        assert!(text.contains(hint), "{method} {path} {body}: {answer}");
    }
}

#[tokio::test]
async fn settings_reach_the_phone() {
    let lab = lab();
    lab.phone("t-set").await;
    let edits = r#"{"battery":{"level":15,"charging":false},"network":"lte","turn":"landscape",
        "place":{"latitude":50.45,"longitude":30.52,"altitude":0,"speed":1.5,"bearing":0},
        "language":"uk-UA","timezone":"Europe/Kyiv","motion":"walk"}"#;
    let (status, answer) = lab.send("PATCH", "/v1/phones/t-set/settings", edits).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["applied"], true);
    assert_eq!(answer["settings"]["turn"], "landscape");
    assert_eq!(answer["settings"]["battery"]["level"], 15);
    let battery = Change::Battery(Battery { level: 15, charging: false });
    let changes = lab.seen.changes.lock().unwrap().clone();
    assert!(changes.contains(&battery) && changes.len() == 7, "{changes:?}");
    assert!(PLAYERS.lock().unwrap().contains(&"t-set".to_string()));

    let auto = r#"{"battery":"auto"}"#;
    let (_, answer) = lab.send("PATCH", "/v1/phones/t-set/settings", auto).await;
    assert!(answer["applied"] == true && answer["settings"]["battery"].is_null(), "{answer}");

    // Nothing is changed if any part of the request is wrong.
    lab.seen.changes.lock().unwrap().clear();
    let half = r#"{"battery":{"level":50,"charging":true},"language":"bad!"}"#;
    let (status, _) = lab.send("PATCH", "/v1/phones/t-set/settings", half).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(lab.seen.changes.lock().unwrap().is_empty());

    let (status, answer) = lab.send("PATCH", "/v1/phones/t-set/settings", r#"{"root":true}"#).await;
    assert_eq!((status, &answer["settings"]["root"]), (StatusCode::OK, &json!(true)), "{answer}");

    let direct = r#"{"direct":true}"#;
    let (status, answer) = lab.send("PATCH", "/v1/phones/t-set/settings", direct).await;
    assert_eq!((status, &answer["settings"]["direct"]), (StatusCode::OK, &json!(true)), "{answer}");
    assert_eq!(answer["applied"], false, "it waits for the next start");
    lab.send("POST", "/v1/phones/t-set/start", "").await;
    let both = r#"{"direct":true,"root":true}"#;
    let (_, answer) = lab.send("PATCH", "/v1/phones/t-set/settings", both).await;
    assert_eq!(answer["applied"], false, "a part of it still waits");
    lab.seen.no_adapters.store(true, Ordering::Relaxed);
    let (status, answer) = lab.send("PATCH", "/v1/phones/t-set/settings", direct).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    let (_, host) = lab.send("GET", "/v1/host", "").await;
    assert_eq!((&host["adapters"], &host["own_engine"]), (&json!(0), &json!(false)));

    // The phone itself may refuse a part; the answer tells what has changed.
    lab.seen.no_network.store(true, Ordering::Relaxed);
    let part = r#"{"battery":{"level":51,"charging":true},"network":"wifi"}"#;
    let (status, answer) = lab.send("PATCH", "/v1/phones/t-set/settings", part).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(answer["error"].as_str().unwrap().contains("battery"), "{answer}");

    let long = format!("<gpx><!--{}--></gpx>", "x".repeat(5 << 20));
    let (status, answer) = lab.send("PUT", "/v1/phones/t-set/route", long).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(answer["error"].as_str().unwrap().contains("route"), "{answer}");

    let route = r#"<gpx><rtept lat="1" lon="1"/><rtept lat="1.001" lon="1"/></gpx>"#;
    let path = "/v1/phones/t-set/route?speed=36&repeat=true";
    let (status, answer) = lab.send("PUT", path, route).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!((answer["seconds"].as_f64().unwrap() - 11.1).abs() < 0.2, "{answer}");
}

#[tokio::test]
async fn a_proxy_is_checked_set_and_ended() {
    let lab = lab();
    let check = r#"{"proxy":"socks5://user:secret@proxy.example:1080"}"#;
    let (status, exit) = lab.send("POST", "/v1/proxy/check", check).await;
    assert_eq!(status, StatusCode::OK, "{exit}");
    assert_eq!((&exit["ip"], &exit["language"]), (&json!("203.0.113.7"), &json!("de-AT")));
    assert_eq!(exit["place"]["timezone"], "Europe/Vienna");
    for wrong in [r#"{"proxy":"ftp://a:1"}"#, r#"{"proxy":""}"#] {
        let (status, answer) = lab.send("POST", "/v1/proxy/check", wrong).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    }

    let new = r#"{"name":"t1","profile":"pixel8","proxy":"proxy.example:8080:user:secret"}"#;
    let (status, phone) = lab.send("POST", "/v1/phones", new).await;
    assert_eq!(status, StatusCode::OK, "{phone}");
    let proxied = &phone["settings"]["proxy"];
    assert_eq!(proxied["address"], "http://user:secret@proxy.example:8080");
    assert_eq!((&proxied["follow"], &proxied["exit"]["ip"]), (&json!(true), &json!("203.0.113.7")));

    let path = "/v1/phones/t1/settings";
    let (status, answer) = lab.send("PATCH", path, r#"{"language":"uk-UA"}"#).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    let full = r#"{"save_traffic":false}"#;
    let (status, answer) = lab.send("PATCH", path, full).await;
    assert_eq!((status, &answer["applied"]), (StatusCode::OK, &json!(false)), "{answer}");
    let own = r#"{"follow_proxy":false,"language":"uk-UA"}"#;
    let (status, answer) = lab.send("PATCH", path, own).await;
    assert_eq!((status, &answer["applied"]), (StatusCode::OK, &json!(false)), "{answer}");
    let proxied = &answer["settings"]["proxy"];
    assert_eq!(
        (&proxied["follow"], &proxied["exit"]["ip"]),
        (&json!(false), &json!("203.0.113.7"))
    );
    assert_eq!(proxied["saving"], json!(false), "another change leaves it as it is");

    lab.seen.no_network.store(true, Ordering::Relaxed);
    let (status, answer) = lab.send("POST", "/v1/phones/t1/start", "").await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{answer}");
    assert!(!answer.to_string().contains("secret"), "{answer}");
    lab.seen.no_network.store(false, Ordering::Relaxed);
    let (_, answer) = lab.send("POST", "/v1/phones/t1/start", "").await;
    assert_eq!(answer["exit"]["ip"], "203.0.113.7", "{answer}");

    let online = async || {
        let mut now = lab.send("GET", "/v1/phones/t1", "").await.1["online"].clone();
        let battery = now.as_object_mut().unwrap().remove("battery");
        assert!(battery.is_some_and(|battery| battery["level"].is_u64()));
        now
    };
    assert_eq!(online().await, json!({ "way": "proxy", "outdated": false }));
    let (_, answer) = lab.send("PATCH", path, r#"{"use_proxy":false}"#).await;
    assert_eq!((&answer["applied"], &answer["settings"]["proxy"]), (&json!(false), &json!(null)));
    let spare = &answer["settings"]["spare_proxy"]["address"];
    assert_eq!(spare, "http://user:secret@proxy.example:8080");
    assert_eq!(online().await, json!({ "way": "proxy", "outdated": true }));
    let (status, answer) = lab.send("POST", "/v1/phones/t1/restart", r#"{"cold":true}"#).await;
    assert_eq!((status, &answer["exit"]), (StatusCode::OK, &json!(null)), "{answer}");
    assert_eq!(online().await, json!({ "way": "direct", "outdated": false }));
    // A phone goes on if the proxy it should get does not work.
    lab.send("PATCH", path, r#"{"use_proxy":true}"#).await;
    lab.seen.no_network.store(true, Ordering::Relaxed);
    let (status, _) = lab.send("POST", "/v1/phones/t1/restart", "").await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(online().await, json!({ "way": "direct", "outdated": true }));
    lab.seen.no_network.store(false, Ordering::Relaxed);

    let (_, answer) = lab.send("PATCH", path, r#"{"proxy":""}"#).await;
    let settings = &answer["settings"];
    assert!(settings["proxy"].is_null() && settings["spare_proxy"].is_null(), "{answer}");
    let (status, _) = lab.send("PATCH", path, r#"{"use_proxy":true}"#).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = lab.send("PATCH", path, r#"{"follow_proxy":true}"#).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = lab.send("PATCH", path, r#"{"save_traffic":true}"#).await;
    assert_eq!(status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn files_are_passed_on_and_cleaned_up() {
    let lab = lab();
    lab.phone("t1").await;
    let big = vec![7u8; 3 << 20];
    let (status, answer) = lab.send("POST", "/v1/phones/t1/install", big.clone()).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(lab.seen.installed.lock().unwrap()[0] == big);
    let (status, answer) = lab.send("PUT", "/v1/phones/t1/camera?name=C:\\my.QR.PNG", "x").await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let changes = lab.seen.changes.lock().unwrap().clone();
    assert!(matches!(&changes[0], Change::Picture(Some(p)) if p.is_file()), "{changes:?}");
    assert_eq!(fs::read_dir(lab.root.join("data/uploads")).unwrap().count(), 0);
    assert_eq!(lab.send("DELETE", "/v1/phones/t1/camera", "").await.1["applied"], true);
}

#[tokio::test]
async fn long_work_is_visible_and_not_repeated() {
    let lab = Arc::new(lab());
    lab.phone("t1").await;
    lab.seen.slow_stop.store(true, Ordering::Relaxed);
    let stopping = {
        let lab = lab.clone();
        tokio::spawn(async move { lab.send("POST", "/v1/phones/t1/stop", "").await })
    };
    let mut busy = Value::Null;
    for _ in 0..200 {
        busy = lab.send("GET", "/v1/phones", "").await.1[0]["busy"].clone();
        if !busy.is_null() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(busy, "saving the state");
    let (status, answer) = lab.send("POST", "/v1/phones/t1/stop", "").await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(answer["error"].as_str().unwrap().contains("saving the state"));
    lab.seen.slow_stop.store(false, Ordering::Relaxed);
    assert_eq!(stopping.await.unwrap().0, StatusCode::OK);
    assert_eq!(lab.send("GET", "/v1/phones", "").await.1[0].get("busy"), None);
}

#[tokio::test]
async fn one_phone_can_be_asked_for() {
    let lab = lab();
    lab.phone("t1").await;
    let (_, phone) = lab.send("GET", "/v1/phones/t1", "").await;
    assert_eq!((&phone["name"], &phone["state"]), (&json!("t1"), &json!("running")));
    assert_eq!(phone, lab.send("GET", "/v1/phones", "").await.1[0]);
    assert_eq!(lab.send("GET", "/v1/phones/t2", "").await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_copy_keeps_the_settings() {
    let lab = lab();
    lab.phone("t1").await;
    lab.send("PATCH", "/v1/phones/t1/settings", r#"{"network":"lte"}"#).await;
    let copy = r#"{"name":"t2"}"#;
    let (status, answer) = lab.send("POST", "/v1/phones/t1/copy", copy).await;
    assert_eq!((status, answer["error"].is_string()), (StatusCode::CONFLICT, true), "{answer}");
    lab.send("POST", "/v1/phones/t1/stop", "").await;
    let (status, phone) = lab.send("POST", "/v1/phones/t1/copy", copy).await;
    assert_eq!(status, StatusCode::OK, "{phone}");
    assert_eq!((&phone["name"], &phone["state"]), (&json!("t2"), &json!("stopped")));
    assert_eq!((&phone["settings"]["network"], &phone["warnings"]), (&json!("lte"), &json!([])));
    assert_eq!(phone.get("busy"), None);
    let one = lab.send("GET", "/v1/phones/t1", "").await.1;
    assert!(phone["identity"]["serial"].is_string());
    assert_ne!(phone["identity"], one["identity"]);
    let twin = lab.send("POST", "/v1/phones/t1/copy", r#"{"name":"t9","same":true}"#).await.1;
    assert_eq!(twin["identity"], one["identity"]);
    for (path, body, code) in [
        ("t1", copy, 409),
        ("t1", r#"{"name":"T"}"#, 400),
        ("t1", "", 400),
        ("ghost", r#"{"name":"t3"}"#, 404),
    ] {
        let path = format!("/v1/phones/{path}/copy?wait=false");
        assert_eq!(lab.send("POST", &path, body).await.0.as_u16(), code, "{path} {body}");
    }
}

#[tokio::test]
async fn a_phone_that_is_being_copied_is_left_alone() {
    let lab = lab();
    lab.phone("t1").await;
    lab.send("POST", "/v1/phones/t1/stop", "").await;
    lab.seen.slow_copy.store(true, Ordering::Relaxed);
    for copy in [r#"{"name":"t2"}"#, r#"{"name":"t3"}"#] {
        let (status, _) = lab.send("POST", "/v1/phones/t1/copy?wait=false", copy).await;
        assert_eq!(status, StatusCode::ACCEPTED, "two copies at once disturb nobody");
    }
    assert_eq!(lab.send("GET", "/v1/phones/t1", "").await.1["busy"], json!("being copied"));
    let (status, answer) = lab.send("POST", "/v1/phones/t1/start?wait=false", "").await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(answer["error"].as_str().unwrap().contains("being copied"), "{answer}");

    lab.seen.slow_copy.store(false, Ordering::Relaxed);
    for _ in 0..200 {
        if lab.send("GET", "/v1/phones/t1", "").await.1.get("busy").is_none() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let events = lab.events(5).await;
    let copies = events.iter().filter(|e| e["action"] == "copy");
    assert_eq!(copies.filter(|e| e["ok"] == json!(true)).count(), 2, "{events:?}");
    let (status, answer) = lab.send("POST", "/v1/phones/t1/start", "").await;
    assert_eq!(status, StatusCode::OK, "{answer}");
}

#[tokio::test]
async fn a_copied_phone_is_free_while_the_copy_still_boots() {
    let lab = lab();
    lab.phone("t1").await;
    lab.send("POST", "/v1/phones/t1/stop", "").await;
    lab.seen.slow_boot.store(true, Ordering::Relaxed);
    lab.send("POST", "/v1/phones/t1/copy?wait=false", r#"{"name":"t2"}"#).await;
    for _ in 0..400 {
        if lab.seen.alive.lock().unwrap().len() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let phones = lab.send("GET", "/v1/phones", "").await.1;
    assert_eq!(phones[0].get("busy"), None, "{phones}");
    assert!(phones[1]["busy"].as_str().unwrap().contains("identifiers"), "{phones}");
    lab.seen.slow_boot.store(false, Ordering::Relaxed);
    assert!(lab.events(4).await.iter().all(|event| event["ok"] == true));
}

#[tokio::test]
async fn a_phone_gets_new_identifiers() {
    let lab = lab();
    lab.phone("t1").await;
    let before = lab.send("GET", "/v1/phones/t1", "").await.1;
    let (status, _) = lab.send("POST", "/v1/phones/t1/renew?wait=false", "").await;
    assert_eq!(status, StatusCode::CONFLICT, "it runs");
    lab.send("POST", "/v1/phones/t1/stop", "").await;
    let (status, after) = lab.send("POST", "/v1/phones/t1/renew", "").await;
    assert_eq!(status, StatusCode::OK, "{after}");
    assert_eq!((&after["state"], &after["warnings"]), (&json!("stopped"), &json!([])));
    assert_ne!(after["identity"]["serial"], before["identity"]["serial"]);
    assert_eq!(lab.events(4).await[3]["action"], "renew");
    assert_eq!(lab.send("POST", "/v1/phones/ghost/renew", "").await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn profiles_come_from_files_and_from_real_phones() {
    let lab = lab();
    let shipped = lab.send("GET", "/v1/profiles", "").await.1;
    assert!(shipped.as_array().unwrap().iter().all(|p| p["own"] == false), "{shipped}");
    let text = include_str!("../../../profiles/pixel8.toml");
    let mine = text.replace("id = \"pixel8\"", "id = \"mine\"");
    let (status, added) = lab.send("POST", "/v1/profiles", mine.clone()).await;
    assert_eq!(status, StatusCode::OK, "{added}");
    assert_eq!((&added["id"], &added["own"]), (&json!("mine"), &json!(true)));
    let read = lab.send("GET", "/v1/profiles/mine", "").await.1;
    assert_eq!(read, json!(mine.as_bytes()), "the file comes back as it was");

    let devices = lab.send("GET", "/v1/devices", "").await.1;
    let first = json!({ "serial": "10.0.0.7:5555", "model": "Pixel 8", "state": "ready" });
    assert_eq!((&devices[0], &devices[1]["state"]), (&first, &json!("unauthorized")));
    let (status, read) = lab.send("POST", "/v1/devices/10.0.0.7:5555/collect", "").await;
    assert_eq!((status, &read["id"]), (StatusCode::OK, &json!("google-pixel-8")), "{read}");
    let phone = r#"{"name":"t1","profile":"google-pixel-8"}"#;
    let (status, phone) = lab.send("POST", "/v1/phones", phone).await;
    assert_eq!(status, StatusCode::OK, "{phone}");
    let warnings = phone["warnings"].to_string();
    assert!(warnings.contains("never had Android 17"), "{warnings}");

    for (method, path, body, code) in [
        ("POST", "/v1/profiles", text, 409),
        ("POST", "/v1/profiles", "?", 400),
        ("POST", "/v1/profiles", "\u{1}not utf-8", 400),
        ("POST", "/v1/profiles", "{\"signals\": []}", 400),
        ("POST", "/v1/profiles", &"#".repeat(300_000), 400),
        ("POST", "/v1/profiles", &"#".repeat(1_100_000), 413),
        ("GET", "/v1/profiles/ghost", "", 404),
        ("GET", "/v1/profiles/..%2F..%2Fapi-token", "", 404),
        ("DELETE", "/v1/profiles/pixel8", "", 409),
        ("DELETE", "/v1/profiles/mine", "", 200),
        ("DELETE", "/v1/profiles/mine", "", 404),
        ("POST", "/v1/devices/B2/collect", "", 409),
        ("POST", "/v1/devices/emulator-5556/collect", "", 404),
    ] {
        let body = if body.starts_with('\u{1}') { vec![0xff] } else { body.as_bytes().to_vec() };
        let (status, answer) = lab.send(method, path, body).await;
        assert_eq!(status.as_u16(), code, "{method} {path}: {answer}");
        assert_eq!(answer["error"].is_string(), code != 200, "{method} {path}: {answer}");
    }
    let ids = lab.send("GET", "/v1/profiles", "").await.1;
    assert_eq!(ids.as_array().unwrap().len(), shipped.as_array().unwrap().len() + 1);
}

#[tokio::test]
async fn nobody_has_to_wait_for_long_work() {
    let lab = lab();
    let create = "/v1/phones?wait=false";
    let wanted = r#"{"name":"t1","profile":"pixel8"}"#;
    lab.seen.slow_boot.store(true, Ordering::Relaxed);
    let (status, answer) = lab.send("POST", create, wanted).await;
    assert_eq!((status, answer), (StatusCode::ACCEPTED, json!({ "accepted": true })));
    // What can be told at once is told at once.
    assert_eq!(lab.send("POST", create, wanted).await.0, StatusCode::CONFLICT);
    let bad = r#"{"name":"T 1","profile":"pixel8"}"#;
    assert_eq!(lab.send("POST", create, bad).await.0, StatusCode::BAD_REQUEST);
    let ghost = lab.send("POST", "/v1/phones/ghost/start?wait=false", "").await;
    assert_eq!(ghost.0, StatusCode::NOT_FOUND);
    let odd = lab.send("POST", "/v1/phones/t1/start?wait=maybe", "").await;
    assert_eq!(odd.0, StatusCode::BAD_REQUEST);
    lab.seen.slow_boot.store(false, Ordering::Relaxed);

    let created = &lab.events(1).await[0];
    assert_eq!((&created["phone"], &created["action"]), (&json!("t1"), &json!("create")));
    assert_eq!((&created["ok"], &created["answer"]["state"]), (&json!(true), &json!("stopped")));
    assert_eq!(created["answer"].get("busy"), None);
    assert!(created["time"].as_u64().unwrap() > 1_700_000_000 && created["seconds"].is_f64());
    // The phone is busy until its event is there, never the other way round.
    while lab.send("GET", "/v1/phones/t1", "").await.1.get("busy").is_some() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    for (number, (action, code)) in
        [("start", 202), ("start", 202), ("stop", 202), ("reset", 202)].into_iter().enumerate()
    {
        let path = format!("/v1/phones/t1/{action}?wait=false");
        let (status, answer) = lab.send("POST", &path, "").await;
        assert_eq!(status.as_u16(), code, "{action} {answer}");
        lab.events(number + 2).await;
        while lab.send("GET", "/v1/phones/t1", "").await.1.get("busy").is_some() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
    assert_eq!(lab.send("DELETE", "/v1/phones/t1?wait=false", "").await.0, StatusCode::ACCEPTED);
    let events = lab.events(6).await;
    let told: Vec<_> = events.iter().map(|event| (&event["action"], &event["ok"])).collect();
    assert_eq!(
        json!(told),
        json!([
            ["create", true],
            ["start", true],
            ["start", false],
            ["stop", true],
            ["reset", true],
            ["delete", true]
        ])
    );
    assert_eq!(events[1]["answer"]["port"], 5556);
    assert!(events[2]["error"].as_str().unwrap().contains("running"));
    assert_eq!(events[2].get("answer"), None);

    let last = events[5]["id"].as_u64().unwrap();
    let (_, news) = lab.send("GET", &format!("/v1/events?after={}", last - 1), "").await;
    assert_eq!((&news["last"], news["events"].as_array().unwrap().len()), (&json!(last), 1));
    let (_, none) = lab.send("GET", &format!("/v1/events?after={last}"), "").await;
    assert_eq!(none, json!({ "last": last, "events": [] }));
}

#[tokio::test]
async fn work_that_was_waited_for_is_told_as_well() {
    let lab = lab();
    lab.phone("t1").await;
    lab.send("POST", "/v1/phones/t1/install", "apk").await;
    lab.send("POST", "/v1/phones/t1/stop", "").await;
    lab.seen.broken.store(true, Ordering::Relaxed);
    let (status, _) = lab.send("POST", "/v1/phones/t1/copy", r#"{"name":"t2"}"#).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    let events = lab.events(5).await;
    let told: Vec<_> = events.iter().map(|event| (&event["action"], &event["ok"])).collect();
    assert_eq!(
        json!(told),
        json!([
            ["create", true],
            ["start", true],
            ["install", true],
            ["stop", true],
            ["copy", false]
        ])
    );
}

#[tokio::test]
async fn three_phones_are_prepared_at_once_and_the_others_wait() {
    let lab = lab();
    lab.seen.slow_boot.store(true, Ordering::Relaxed);
    for number in 1..=5 {
        let wanted = json!({ "name": format!("t{number}"), "profile": "pixel8" }).to_string();
        let answer = lab.send("POST", "/v1/phones?wait=false", wanted).await;
        assert_eq!(answer.0, StatusCode::ACCEPTED);
    }
    let mut waiting = 0;
    for _ in 0..400 {
        let phones = lab.send("GET", "/v1/phones", "").await.1;
        let phones = phones.as_array().unwrap();
        waiting = phones.iter().filter(|phone| phone["busy"] == "waiting for its turn").count();
        let alive = lab.seen.alive.lock().unwrap().len();
        if phones.len() == 5 && waiting == 2 && alive == 3 {
            assert!(phones.iter().all(|phone| phone["state"] == "unready"));
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let alive = lab.seen.alive.lock().unwrap().len();
    assert_eq!((waiting, alive), (2, 3));
    lab.seen.slow_boot.store(false, Ordering::Relaxed);
    assert!(lab.events(5).await.iter().all(|event| event["ok"] == true));
}

/// Ask for the same of four phones, one after another, and wait until the
/// first is at work and the others are in the line behind it.
async fn line_up(lab: &Lab, action: &str) -> Vec<String> {
    let names: Vec<String> = ["d", "b", "a", "c"].map(String::from).to_vec();
    for (before, name) in names.iter().enumerate() {
        let path = format!("/v1/phones/{name}/{action}?wait=false");
        assert_eq!(lab.send("POST", &path, "").await.0, StatusCode::ACCEPTED);
        let mut waiting = usize::MAX;
        for _ in 0..400 {
            let phones = lab.send("GET", "/v1/phones", "").await.1;
            let busy = phones.as_array().unwrap().iter().filter(|phone| !phone["busy"].is_null());
            waiting = busy.filter(|phone| phone["busy"] == "waiting for its turn").count();
            if waiting == before {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(waiting, before, "{action} {name}");
    }
    names
}

#[tokio::test]
async fn phones_start_and_stop_one_after_another() {
    let lab = lab();
    for name in ["a", "b", "c", "d"] {
        let wanted = json!({ "name": name, "profile": "pixel8" }).to_string();
        assert_eq!(lab.send("POST", "/v1/phones", wanted).await.0, StatusCode::OK);
    }
    lab.seen.launched.lock().unwrap().clear();
    lab.seen.slow_boot.store(true, Ordering::Relaxed);
    let names = line_up(&lab, "start").await;
    // The first one has its turn, but may not have come to the engine yet.
    for _ in 0..400 {
        if !lab.seen.alive.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(lab.seen.alive.lock().unwrap().len(), 1);
    lab.seen.slow_boot.store(false, Ordering::Relaxed);
    let events = lab.events(8).await;
    assert!(events.iter().all(|event| event["ok"] == true), "{events:?}");
    assert_eq!(*lab.seen.launched.lock().unwrap(), names);

    lab.seen.slow_stop.store(true, Ordering::Relaxed);
    line_up(&lab, "stop").await;
    assert_eq!(lab.seen.alive.lock().unwrap().len(), 4);
    lab.seen.slow_stop.store(false, Ordering::Relaxed);
    let events = lab.events(12).await;
    let stopped: Vec<_> = events[8..].iter().map(|event| event["phone"].clone()).collect();
    assert_eq!(json!(stopped), json!(names));
    assert_eq!(lab.seen.alive.lock().unwrap().len(), 0);
}

#[tokio::test]
async fn the_host_and_small_pictures_are_shown() {
    let lab = lab();
    lab.phone("t1").await;
    let (_, host) = lab.send("GET", "/v1/host", "").await;
    assert_eq!((&host["free_ram_mb"], &host["total_ram_mb"]), (&json!(20_000), &json!(32_000)));
    let load = json!({ "cores": null, "ram_mb": 1500, "disk_mb": 2300 });
    assert_eq!((&host["free_disk_mb"], &host["phones"]["t1"]), (&json!(80_000), &load));

    // The width of a PNG file is in its bytes 16 to 19.
    let width = |png: Value| -> u64 {
        let bytes = png.as_array().unwrap()[16..20].to_vec();
        bytes.iter().fold(0, |sum, byte| sum << 8 | byte.as_u64().unwrap())
    };
    let path = "/v1/phones/t1/screen.png";
    assert_eq!(width(lab.send("GET", path, "").await.1), 1000);
    assert_eq!(width(lab.send("GET", &format!("{path}?size=320"), "").await.1), 320);
    assert_eq!(lab.send("GET", &format!("{path}?size=big"), "").await.0, StatusCode::BAD_REQUEST);
}

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// A running phone t1 behind a real port, and its screen.
async fn live(flood: bool) -> (Lab, Socket) {
    let (root, seen, setup) = setup();
    seen.flood.store(flood, Ordering::Relaxed);
    let lab = Lab { root, seen, api: Router::new() };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    setup.manager.create("t1", &pixel(), &|_| {}).unwrap();
    let start = litedroid_core::Start { headless: true, cold: false, root: None, direct: None };
    setup.manager.start("t1", start, &|_| {}).unwrap();
    tokio::spawn(serve(setup, listener));

    let size = if flood { 4000 } else { 200 };
    let url = format!("ws://{address}/v1/phones/t1/live?size={size}");
    assert!(tokio_tungstenite::connect_async(&url).await.is_err());
    let mut request = url.into_client_request().unwrap();
    let offer = format!("litedroid, {TOKEN}");
    request.headers_mut().insert("sec-websocket-protocol", offer.parse().unwrap());
    let (socket, answer) = tokio_tungstenite::connect_async(request).await.unwrap();
    // The token must not come back in the answer.
    assert_eq!(answer.headers()["sec-websocket-protocol"], "litedroid");
    (lab, socket)
}

impl Lab {
    async fn inputs(&self, count: usize) -> Vec<Input> {
        for _ in 0..200 {
            if self.seen.inputs.lock().unwrap().len() == count {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        self.seen.inputs.lock().unwrap().clone()
    }
}

#[tokio::test]
async fn fingers_work_while_pictures_are_stuck() {
    let (lab, mut socket) = live(true).await;
    // Nobody takes the pictures, so they fill every buffer on the way.
    tokio::time::sleep(Duration::from_millis(300)).await;
    socket.send(Message::text(r#"{"key":"GoHome"}"#)).await.unwrap();
    assert_eq!(lab.inputs(1).await, [Input::Key("GoHome".into())]);
}

#[tokio::test]
async fn quick_typing_goes_in_bigger_pieces() {
    let (lab, mut socket) = live(false).await;
    let letters = "їжачок".chars().map(|c| json!({ "text": c }));
    let keys = [json!({ "key": "Enter" }), json!({ "text": "a" })];
    for input in letters.chain(keys) {
        socket.send(Message::text(input.to_string())).await.unwrap();
    }
    let mut inputs = Vec::new();
    for _ in 0..200 {
        inputs = lab.seen.inputs.lock().unwrap().clone();
        if inputs.last() == Some(&Input::Text("a".into())) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let end = inputs.split_off(inputs.len() - 2);
    assert_eq!(end, [Input::Key("Enter".into()), Input::Text("a".into())]);
    assert!(inputs.len() < 6, "{inputs:?}");
    let typed = inputs.iter().map(|input| match input {
        Input::Text(text) => text.as_str(),
        other => panic!("{other:?}"),
    });
    assert_eq!(typed.collect::<String>(), "їжачок");
}

#[tokio::test]
async fn no_finger_stays_down_when_the_viewer_leaves() {
    let (lab, mut socket) = live(false).await;
    for text in [
        r#"{"touch":{"x":5,"y":6,"id":0,"down":true}}"#,
        r#"{"touch":{"x":8,"y":9,"id":1,"down":true}}"#,
        r#"{"touch":{"x":5,"y":6,"id":0,"down":false}}"#,
    ] {
        socket.send(Message::text(text)).await.unwrap();
    }
    lab.inputs(3).await;
    drop(socket);
    let inputs = lab.inputs(4).await;
    let up = Touch { x: 8, y: 9, id: 1, down: false };
    assert_eq!(inputs[3..], [Input::Touch(up)], "{inputs:?}");
}

#[tokio::test]
async fn the_screen_and_fingers_share_a_socket() {
    let (lab, mut socket) = live(false).await;
    let frame = socket.next().await.unwrap().unwrap().into_data();
    assert_eq!(&frame[..8], [200, 0, 1, 0, 0, 0, 0, 0]);
    assert_eq!(frame.len(), 8 + 200 * 3);
    for text in [
        r#"{"touch":{"x":5,"y":6,"down":true}}"#,
        r#"{"touch":{"x":5,"y":7,"id":0,"down":false}}"#,
        r#"{"key":"GoHome"}"#,
        r#"{"text":"їжак"}"#,
        r#"{"paste":"a\nb"}"#,
        r#"{"dance":1}"#,
    ] {
        socket.send(Message::text(text)).await.unwrap();
    }
    let complaint = socket.next().await.unwrap().unwrap().into_text().unwrap();
    assert!(complaint.contains("dance"), "{complaint}");
    let inputs = lab.inputs(5).await;
    assert_eq!(inputs.len(), 5);
    assert!(matches!(inputs[1], Input::Touch(touch) if touch.y == 7 && !touch.down));
    assert_eq!(inputs[3], Input::Text("їжак".into()));
    assert_eq!(inputs[4], Input::Paste("a\nb".into()));

    // When the phone closes, so does the socket.
    lab.seen.alive.lock().unwrap().clear();
    let end = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(Ok(message)) = socket.next().await {
            if message.is_close() {
                break;
            }
        }
    });
    end.await.expect("the socket must close");
}

fn pixel() -> litedroid_core::NewPhone {
    let profile = litedroid_profiles::builtin().into_iter().next().unwrap();
    litedroid_core::NewPhone { profile, android: 17, ram_mb: 2048, cores: 2, proxy: None }
}

#[test]
fn the_token_is_made_once_and_kept() {
    let folder = std::env::temp_dir().join(format!("litedroid-token-{}", std::process::id()));
    let token = token::load_or_create(&folder).unwrap();
    assert!(token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_eq!(token::load_or_create(&folder).unwrap(), token);
    fs::write(token::path(&folder), "").unwrap();
    assert!(token::load_or_create(&folder).unwrap_err().to_string().contains("delete it"));
    fs::remove_dir_all(&folder).unwrap();
    assert!(token::same("abc", "abc") && !token::same("abd", "abc") && !token::same("", "abc"));
}

impl Lab {
    /// Wait until the computer is described like this.
    async fn host(&self, wanted: impl Fn(&Value) -> bool) -> Value {
        let mut host = Value::Null;
        for _ in 0..400 {
            host = self.send("GET", "/v1/host", "").await.1;
            if wanted(&host) {
                return host;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("{host}");
    }

    fn installs(&self) -> Vec<u8> {
        self.seen.installs.lock().unwrap().clone()
    }
}

fn idle(host: &Value) -> bool {
    host["adapters_work"].is_null()
}

#[tokio::test]
async fn adapters_are_added_until_every_phone_can_have_one() {
    let lab = lab();
    for (there, next) in [(8, json!(12)), (12, json!(15)), (15, json!(null))] {
        let (code, answer) = lab.send("POST", "/v1/adapters", "").await;
        assert_eq!(code, StatusCode::ACCEPTED, "{answer}");
        let host = lab.host(|host| idle(host) && host["adapters"] == there).await;
        assert_eq!((&host["adapters_next"], &host["adapters_error"]), (&next, &json!(null)));
    }
    assert_eq!(lab.installs(), [8, 12, 15]);
    assert_eq!(lab.send("POST", "/v1/adapters", "").await.0, StatusCode::CONFLICT);
}

#[tokio::test]
async fn adapters_wait_for_phones_that_use_some_and_new_starts_wait_for_them() {
    let lab = lab();
    lab.phone("t1").await;
    assert_eq!(lab.send("GET", "/v1/phones/t1", "").await.1["online"]["way"], "direct");
    lab.send("POST", "/v1/adapters", "").await;
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(lab.host(|_| true).await["adapters_work"], "waiting");
    assert_eq!(lab.send("POST", "/v1/adapters", "").await.0, StatusCode::CONFLICT);
    assert!(lab.installs().is_empty());

    lab.seen.slow_install.store(true, Ordering::Relaxed);
    lab.send("POST", "/v1/phones/t1/stop", "").await;
    lab.host(|host| host["adapters_work"] == "adding").await;
    let launched = lab.seen.launched.lock().unwrap().len();
    lab.send("POST", "/v1/phones/t1/start?wait=false", "").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let (_, phone) = lab.send("GET", "/v1/phones/t1", "").await;
    assert_eq!(phone["busy"], "waiting for the network adapters");
    assert_eq!(lab.seen.launched.lock().unwrap().len(), launched);
    lab.seen.slow_install.store(false, Ordering::Relaxed);
    lab.host(idle).await;
    lab.events(4).await;
    assert_eq!(lab.seen.launched.lock().unwrap().len(), launched + 1);
}

#[tokio::test]
async fn a_window_offers_the_first_adapters_until_it_is_answered() {
    assert_eq!(lab().host(|_| true).await["adapters_offer"], false, "nobody sees it there");
    for answer in ["", r#"{"add":false}"#] {
        let (root, seen, setup) = setup();
        let data = setup.data.clone();
        let api = router(Setup { offer_adapters: true, ..setup });
        let lab = Lab { root, seen, api };
        assert_eq!(lab.host(|_| true).await["adapters_offer"], true);
        assert!(lab.installs().is_empty(), "nothing happens without an answer");
        lab.seen.not_allowed.store(true, Ordering::Relaxed);
        let (code, _) = lab.send("POST", "/v1/adapters", answer).await;
        assert!(code.is_success());
        let host = lab.host(|host| host["adapters_offer"] == false && idle(host)).await;
        assert_eq!(host["adapters"], 1);
        assert!(data.join("adapters-asked").exists());
        assert_eq!(lab.installs().len(), usize::from(answer.is_empty()));
    }
}

#[tokio::test]
async fn a_failed_installation_is_told_and_can_be_repeated() {
    let lab = lab();
    lab.seen.not_allowed.store(true, Ordering::Relaxed);
    lab.send("POST", "/v1/adapters", "").await;
    let host = lab.host(|host| !host["adapters_error"].is_null()).await;
    assert_eq!((&host["adapters_error"], &host["adapters"]), (&json!("not allowed"), &json!(1)));
    lab.seen.not_allowed.store(false, Ordering::Relaxed);
    lab.send("POST", "/v1/adapters", "").await;
    let host = lab.host(|host| idle(host) && host["adapters"] == 8).await;
    assert!(host["adapters_error"].is_null());
}
