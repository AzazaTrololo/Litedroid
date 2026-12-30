//! The program itself runs on Android only, see `tools/probe/state.py root`.

#[path = "../su/wish.rs"]
mod wish;

use wish::{SHELL, SHELL_UID, for_stock, understand};

fn asked(words: &[&str]) -> (u32, Vec<String>) {
    let wish = understand(words.iter().map(Into::into)).unwrap();
    (wish.uid, wish.command.iter().map(|word| word.to_string_lossy().into_owned()).collect())
}

fn wants(uid: u32, command: &[&str]) -> (u32, Vec<String>) {
    (uid, command.iter().map(|word| word.to_string()).collect())
}

#[test]
fn apps_ask_for_root_in_many_ways() {
    let shell = wants(0, &[SHELL]);
    for words in [&[][..], &["-"], &["root"], &["0"], &["-l"], &["--mount-master"], &["-mm"]] {
        assert_eq!(asked(words), shell, "{words:?}");
    }
    let id = wants(0, &[SHELL, "-c", "id"]);
    for words in [
        &["-c", "id"][..],
        &["root", "-c", "id"],
        &["0", "-c", "id"],
        &["-t", "1", "-c", "id"],
        &["-cn", "u:r:su:s0", "--command", "id"],
    ] {
        assert_eq!(asked(words), id, "{words:?}");
    }
    assert_eq!(asked(&["-c", "ls", "-l", "/data"]), wants(0, &[SHELL, "-c", "ls -l /data"]));
    assert_eq!(asked(&["-s", "/bin/x", "-c", "id"]), wants(0, &["/bin/x", "-c", "id"]));
}

#[test]
fn only_what_the_stock_su_understands_goes_to_it() {
    let stock = |words: &[&str]| for_stock(&words.iter().map(Into::into).collect::<Vec<_>>());
    assert!(stock(&["0", "sh", "-c", "id"]) && stock(&["0"]) && stock(&[]));
    assert!(!stock(&["-c", "id"]) && !stock(&["shell", "-c", "id"]) && !stock(&["0", "-c", "id"]));
}

#[test]
fn commands_of_android_itself_are_understood_too() {
    assert_eq!(asked(&["0", "ls", "-c", "/data"]), wants(0, &["ls", "-c", "/data"]));
    assert_eq!(asked(&["shell", "id", "-u"]), wants(SHELL_UID, &["id", "-u"]));
    assert_eq!(asked(&["10150", "-c", "id"]), wants(10150, &[SHELL, "-c", "id"]));
    assert!(understand(["nobody2".into()].into_iter()).unwrap_err().contains("nobody2"));
    assert!(understand(["-s".into()].into_iter()).is_err());
}
