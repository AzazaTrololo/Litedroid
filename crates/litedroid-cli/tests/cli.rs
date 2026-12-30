use std::fs;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::Duration;

struct Data(PathBuf);

impl Data {
    fn new(test: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("litedroid-cli-{test}-{}", std::process::id()));
        fs::create_dir_all(root.join("phones")).unwrap();
        Self(root)
    }

    fn add_phone(&self, name: &str) -> PathBuf {
        let folder = self.0.join("phones").join(name);
        fs::create_dir_all(&folder).unwrap();
        let record = r#"{"android":17,"ram_mb":2048,"profile":{"device":{"id":"pixel8",
            "manufacturer":"Google","brand":"google","model":"Pixel 8","name":"shiba",
            "device":"shiba","android":[17],"source":"test"},
            "screen":{"width":1080,"height":2400,"density":420}}}"#;
        fs::write(folder.join("phone.json"), record).unwrap();
        folder
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_litedroid"))
            .args(args)
            .env("LITEDROID_DATA", &self.0)
            .env("ANDROID_HOME", self.0.join("sdk"))
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }
}

impl Drop for Data {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn out(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn err(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn an_error_does_not_wait_for_a_key_where_nobody_sees_it() {
    // As scripts and services start programs: with a console, but no window.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let data = Data::new("hidden");
    let mut program = Command::new(env!("CARGO_BIN_EXE_litedroid"))
        .args(["stop", "ghost"])
        .env("LITEDROID_DATA", &data.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .unwrap();
    let code = (0..100).find_map(|_| {
        thread::sleep(Duration::from_millis(50));
        program.try_wait().unwrap()
    });
    let _ = program.kill();
    assert_eq!(code.expect("it waits for ever").code(), Some(1));
}

#[test]
fn lists_phones_for_people_and_scripts() {
    let data = Data::new("list");
    data.add_phone("work");
    let text = out(&data.run(&["list"]));
    assert!(
        text.contains("work") && text.contains("Pixel 8") && text.contains("stopped"),
        "{text}"
    );
    let json: serde_json::Value =
        serde_json::from_slice(&data.run(&["list", "--json"]).stdout).unwrap();
    assert_eq!(json[0]["name"], "work");
    assert_eq!(json[0]["state"], "stopped");
}

#[test]
fn errors_go_to_stderr_with_a_failing_code() {
    let data = Data::new("errors");
    let output = data.run(&["start", "ghost"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(err(&output).contains("ghost") && out(&output).is_empty());

    let output = data.run(&["start", "ghost", "--json"]);
    assert_eq!(output.status.code(), Some(1));
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(json["error"].as_str().unwrap().contains("ghost"));
}

#[test]
fn deleting_from_a_script_needs_yes() {
    let data = Data::new("delete");
    let folder = data.add_phone("work");
    let output = data.run(&["delete", "work"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(err(&output).contains("--yes"), "{}", err(&output));
    assert!(folder.exists());
    assert!(data.run(&["delete", "work", "--yes"]).status.success());
    assert!(!folder.exists());
}

#[test]
fn create_explains_unknown_profiles_and_missing_images() {
    let data = Data::new("create");
    let output = data.run(&["create", "a", "--profile", "nokia"]);
    assert!(err(&output).contains("pixel8"), "{}", err(&output));
    let output = data.run(&["create", "a", "--number", "12"]);
    assert!(err(&output).contains("3 to 15 digits"), "{}", err(&output));
    let output = data.run(&["create", "a"]);
    assert!(err(&output).contains("system-images;android-37.2"), "{}", err(&output));
    assert!(!data.0.join("phones/a").exists());
}

#[test]
fn shows_profiles_and_images() {
    let data = Data::new("show");
    assert!(out(&data.run(&["profiles"])).contains("Pixel 8"));
    assert!(out(&data.run(&["images"])).contains("not installed"));
}

#[test]
fn state_of_a_stopped_phone_is_kept_for_its_next_start() {
    let data = Data::new("state");
    data.add_phone("work");
    let gpx = data.0.join("walk.gpx");
    fs::write(&gpx, r#"<gpx><rtept lat="1" lon="1"/><rtept lat="1.001" lon="1"/></gpx>"#).unwrap();
    for args in [
        &["battery", "work", "--level", "42", "--charging"][..],
        &["network", "work", "--type", "5g"],
        &["motion", "work", "--mode", "hand"],
        &["root", "work", "on"],
        &["locale", "work", "--language", "uk-UA", "--timezone", "Europe/Kyiv"],
        &["gps", "work", "--point", "-33.9,151.2", "--altitude", "-3", "--speed", "36"],
    ] {
        let output = data.run(args);
        assert!(out(&output).contains("next start"), "{args:?} {}", err(&output));
    }
    let list = data.run(&["--json", "list"]);
    let json: serde_json::Value = serde_json::from_slice(&list.stdout).unwrap();
    let settings = &json[0]["settings"];
    assert_eq!(settings["battery"]["level"], 42);
    assert_eq!(settings["network"], "5g");
    assert_eq!(settings["root"], true);
    assert_eq!(settings["motion"], "hand");
    assert_eq!(settings["timezone"], "Europe/Kyiv");
    assert_eq!(settings["place"]["latitude"], -33.9);
    assert_eq!(settings["place"]["speed"], 10.0);
    let output = data.run(&["gps", "work", "--route", gpx.to_str().unwrap()]);
    assert!(out(&output).contains("2 points"), "{}", err(&output));
}

#[test]
fn the_direct_network_is_chosen_for_the_next_start() {
    let data = Data::new("direct");
    data.add_phone("work");
    let list = data.run(&["--json", "adapters"]);
    let json: serde_json::Value = serde_json::from_slice(&list.stdout).unwrap();
    // It depends on the computer whether there are any.
    let installed = json["adapters"].as_array().is_some_and(|all| !all.is_empty());
    let on = data.run(&["direct", "work", "on"]);
    assert_eq!(on.status.success(), installed);
    assert!(installed || err(&on).contains("litedroid adapters install"), "{}", err(&on));
    let off = data.run(&["direct", "work", "off"]);
    assert!(out(&off).contains("next start"), "{}", err(&off));
    let refused = data.run(&["adapters", "install"]);
    assert!(err(&refused).contains("--yes"), "{}", err(&refused));
}

#[test]
fn a_newer_engine_is_fetched_only_when_somebody_wants_it() {
    let data = Data::new("engine");
    let list = data.run(&["--json", "engine"]);
    let json: serde_json::Value = serde_json::from_slice(&list.stdout).unwrap();
    assert!(json["own"].is_null(), "{json}");
    assert!(out(&data.run(&["engine"])).contains("litedroid engine install"));
    let refused = data.run(&["engine", "install"]);
    assert!(err(&refused).contains("--yes"), "{}", err(&refused));
    let removed = data.run(&["engine", "remove", "--yes"]);
    assert!(removed.status.success(), "{}", err(&removed));
}

#[test]
fn a_proxy_is_remembered_while_the_phone_goes_without_it() {
    let data = Data::new("proxy");
    data.add_phone("work");
    let proxy = |word: &str| data.run(&["proxy", "work", word]);
    let on = proxy("on");
    assert!(err(&on).contains("give its address first"), "{}", err(&on));
    for (word, answer) in [
        ("socks5://user:secret@proxy.example:1080", "everything goes through the proxy"),
        ("off", "no proxy"),
        ("on", "everything goes through the proxy"),
        ("forget", "no proxy"),
    ] {
        let output = proxy(word);
        assert!(out(&output).contains(answer), "{word}: {}{}", out(&output), err(&output));
        assert!(!out(&output).contains("secret"));
    }
    assert!(!proxy("on").status.success());
}

#[test]
fn wrong_state_is_explained() {
    let data = Data::new("wrong");
    data.add_phone("work");
    for (args, hint) in [
        (&["battery", "work", "--level", "101"][..], "100"),
        (&["gps", "work", "--point", "50.45"], "latitude,longitude"),
        (&["gps", "work", "--point", "95,1"], "latitude"),
        (&["gps", "work"], "--route"),
        (&["network", "work", "--type", "6g"], "lte"),
        (&["camera", "work", "--picture", "a.txt"], "jpg"),
        (&["locale", "work", "--timezone", "a b"], "Europe/Kyiv"),
    ] {
        let output = data.run(args);
        assert!(!output.status.success() && err(&output).contains(hint), "{args:?} {output:?}");
    }
}

#[test]
fn only_a_known_phone_is_copied_and_only_to_a_free_name() {
    let data = Data::new("copy");
    data.add_phone("work");
    let copy = |from: &str, name: &str| err(&data.run(&["copy", from, name]));
    assert!(copy("ghost", "second").contains("ghost"));
    assert!(copy("work", "work").contains("exists"));
    assert!(copy("work", "Second").contains("name"));
}

#[test]
fn own_profiles_are_added_shown_and_deleted() {
    let data = Data::new("own");
    let shown = out(&data.run(&["profile", "show", "pixel8"]));
    assert!(shown.contains("shiba"), "{shown}");
    let file = data.0.join("mine.toml");
    fs::write(&file, shown.replace("id = \"pixel8\"", "id = \"mine\"")).unwrap();
    let added = data.run(&["profile", "add", file.to_str().unwrap()]);
    assert_eq!(added.status.code(), Some(0), "{}", err(&added));
    let list = out(&data.run(&["profiles"]));
    assert!(list.lines().any(|l| l.starts_with("mine") && l.contains("your own")), "{list}");
    let refused = data.run(&["profile", "delete", "mine"]);
    assert!(err(&refused).contains("--yes"), "{}", err(&refused));
    assert_eq!(data.run(&["profile", "delete", "mine", "--yes"]).status.code(), Some(0));
    assert!(!out(&data.run(&["profiles"])).contains("mine"));
    let gone = data.run(&["profile", "delete", "mine", "--yes"]);
    assert!(err(&gone).contains("litedroid profiles"), "{}", err(&gone));
}

/// The file people start the program with from the folder of the project.
#[test]
fn the_launcher_passes_words_and_codes_on() {
    let data = Data::new("launcher");
    let folder = data.0.join("a folder (1) & more");
    let program = folder.join("target/release/litedroid.exe");
    fs::create_dir_all(program.parent().unwrap()).unwrap();
    fs::copy(env!("CARGO_BIN_EXE_litedroid"), &program).unwrap();
    let launcher = folder.join("litedroid.cmd");
    fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/../../litedroid.cmd"), &launcher).unwrap();
    let run = |args: &[&str]| {
        let mut command = Command::new(&launcher);
        command.args(args).env("LITEDROID_DATA", &data.0).env("ANDROID_HOME", data.0.join("sdk"));
        command.stdin(Stdio::null()).output().unwrap()
    };
    assert!(out(&run(&["profiles"])).contains("Pixel 8"));
    let output = run(&["start", "a ghost"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(err(&output).contains("a ghost"), "{}", err(&output));
}
