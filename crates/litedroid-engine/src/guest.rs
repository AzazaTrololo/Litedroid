//! Commands that run inside Android. Values were checked by `Change::check`.

use crate::change::{Battery, Look, Network};

/// `TelephonyManager.NETWORK_TYPE_*` numbers allowed for each generation.
const GSM_TO_3G: [u32; 8] = [1, 2, 16, 3, 8, 9, 10, 15];
const LTE: [u32; 2] = [13, 19];
const NR: [u32; 1] = [20];

pub fn network(network: Network) -> String {
    let (types, expected): (Vec<u32>, &str) = match network {
        Network::Wifi => {
            return format!(
                "{ONLINE}cmd connectivity airplane-mode disable && svc wifi enable\n\
                 sim() {{ case \"$(getprop gsm.sim.state)\" in ''|UNKNOWN|NOT_READY) false;; esac; }}\n\
                 for i in $(seq 20); do\n\
                 online WIFI && {{ sim || [ $i -gt 10 ]; }} && exit 0; sleep 1; done\n\
                 echo 'Wi-Fi did not connect'; exit 1"
            );
        }
        Network::Offline => {
            return "svc wifi disable && cmd connectivity airplane-mode enable".to_string();
        }
        Network::FiveG => ([&GSM_TO_3G[..], &LTE, &NR].concat(), "NR*"),
        Network::Lte => ([&GSM_TO_3G[..], &LTE].concat(), "LTE*"),
        Network::ThreeG => (GSM_TO_3G.to_vec(), "UMTS*|HS*|EDGE*|GPRS*"),
    };
    let mask: u32 = types.iter().map(|t| 1 << (t - 1)).sum();
    // The modem only picks the network again when it registers anew.
    format!(
        "{ONLINE}for i in $(seq 40); do [ \"$(getprop gsm.sim.state)\" = LOADED ] && break; sleep 0.5; done\n\
         svc wifi disable && svc data enable && \
         cmd phone set-allowed-network-types-for-users -s 0 {mask:b} >/dev/null || exit 1\n\
         ready() {{ case \"$(getprop gsm.network.type)\" in {expected}) online MOBILE;; *) false;; esac; }}\n\
         ready && [ \"$(settings get global airplane_mode_on)\" = 0 ] && exit 0\n\
         cmd connectivity airplane-mode enable; sleep 1; cmd connectivity airplane-mode disable\n\
         for i in $(seq 20); do sleep 1; ready && exit 0; done\n\
         echo \"no mobile data; the phone reports network type: $(getprop gsm.network.type)\"; exit 1"
    )
}

/// Whether Android has a lasting connection of the given kind. A phone that
/// just woke up reports its old one for a moment and then connects again.
const ONLINE: &str = "up() { dumpsys connectivity | grep -q \"ni{$1.* CONNECTED\"; }\n\
                      online() { up $1 && sleep 1.5 && up $1; }\n";

/// Android 14 has no command for this. There the property counts, which is read
/// when everything above the kernel starts, so all of that starts anew. It takes
/// ten seconds and closes the apps. The network and the SIM come back some
/// seconds later, and until then an app would find itself offline.
pub fn language(tag: &str) -> String {
    // The command prints nothing useful on failure, so read the result back.
    format!(
        "{ONLINE}net() {{ up WIFI && echo WIFI || {{ up MOBILE && echo MOBILE; }}; getprop gsm.sim.state; }}\n\
         case \"$(cmd locale help)\" in\n\
         *set-device-locale*) cmd locale set-device-locale {tag}; \
         now=$(cmd locale get-device-locale);;\n\
         *) now() {{ getprop persist.sys.locale | grep . || getprop ro.product.locale; }}\n\
         [ \"$(now)\" = {tag} ] || {{ was=$(net); \
         su 0 sh -c 'setprop persist.sys.locale {tag}; setprop sys.boot_completed 0; \
         setprop ctl.restart zygote'; \
         for i in $(seq 80); do sleep 0.5; [ \"$(getprop sys.boot_completed)\" = 1 ] && break; \
         done; for i in $(seq 40); do [ \"$(net)\" = \"$was\" ] && break; sleep 0.5; done; }}\n\
         now=$(now);;\n\
         esac\n\
         [ \"$now\" = {tag} ] || {{ echo \"the language stayed $now\"; exit 1; }}"
    )
}

pub fn timezone(zone: &str) -> String {
    format!(
        "settings put global auto_time_zone 0; cmd alarm set-timezone {zone} >/dev/null; \
         now=$(getprop persist.sys.timezone); \
         [ \"$now\" = {zone} ] || {{ echo \"the time zone stayed $now\"; exit 1; }}"
    )
}

/// Google's images know the access points of only a few operators, and without
/// one the phone registers but has no mobile data.
pub fn access_point(numeric: &str) -> String {
    let (mcc, mnc) = numeric.split_at(3);
    let texts = [
        ("name", "Internet"),
        ("apn", "internet"),
        ("type", "default,supl"),
        ("numeric", numeric),
        ("mcc", mcc),
        ("mnc", mnc),
        ("protocol", "IPV4V6"),
        ("roaming_protocol", "IPV4V6"),
    ];
    let texts: String = texts.iter().map(|(k, v)| format!(" --bind {k}:s:{v}")).collect();
    let table = "--uri content://telephony/carriers";
    format!(
        "su 0 content query {table} --where numeric={numeric} --projection apn | grep -q Row: || \
         su 0 content insert {table}{texts} --bind carrier_enabled:i:1 --bind current:i:1"
    )
}

/// Suggestions made on the device. A new phone downloads 360 MB for them,
/// keeps 550 MB of models and 100 MB of processes; apps hardly notice them.
const HELPERS: [&str; 2] = ["com.google.android.as.oss", "com.google.android.as"];

/// Switch the helpers off where Android can do without them.
///
/// One of them also finds phone numbers and addresses in texts for every app.
/// The simpler service that takes over must be named with `override`: Google's
/// servers erase a plain `put` within minutes. Android 14 has no `override`,
/// and says so without failing, so there the helpers stay.
pub fn quiet() -> String {
    let finder = "textclassifier textclassifier_service_package_override";
    format!(
        "s=com.google.android.ext.services; device_config override {finder} $s; \
         [ \"$(device_config get {finder})\" = $s ] || exit 0; \
         for p in {}; do if pm path $p >/dev/null; then \
         pm disable-user --user 0 $p || exit 1; fi; done",
        HELPERS.join(" ")
    )
}

/// What downloads most on a new phone: dictionaries of the keyboard, 80 MB on
/// Android 17, and on Android 14 also 200 MB for the search and 50 MB for the
/// helpers, which cannot be switched off there.
const HUNGRY: [&str; 5] = [
    "com.google.android.inputmethod.latin",
    "com.google.android.googlequicksearchbox",
    "com.google.android.as.oss",
    "com.google.android.as",
    "com.google.android.youtube",
];

/// Tell Android that the Wi-Fi costs money, as mobile data does anyway, and that
/// these apps may use such networks only while they are open. Both outlive a
/// restart, unlike a firewall. Right after the first start Android does not know
/// its Wi-Fi yet.
pub fn sparing(on: bool) -> String {
    let first = HUNGRY[0];
    let (word, metered) = if on { ("add", "true") } else { ("remove", "undefined") };
    // People may have set the same by hand, but hardly for the keyboard.
    let ours = "case \" $(cmd netpolicy list restrict-background-blacklist) \" in \
                *\" $(uid $first) \"*) ;; *) exit 0;; esac\n";
    format!(
        "all=$(pm list packages -U); first={first}\n\
         uid() {{ echo \"$all\" | sed -n \"s/^package:$1 uid://p\"; }}\n\
         wifi() {{ cmd netpolicy list wifi-networks | grep ';' | sort -u; }}\n\
         {}for p in {}; do u=$(uid $p); \
         [ -n \"$u\" ] && cmd netpolicy {word} restrict-background-blacklist $u >/dev/null; done\n\
         for i in $(seq 40); do [ -n \"$(wifi)\" ] && break; sleep 0.5; done\n\
         wifi | while IFS=';' read -r name _; do \
         cmd netpolicy set metered-network \"$name\" {metered} </dev/null; done\n\
         for i in $(seq 10); do case \"$(wifi)\" in *';true'*) now=true;; *';'*) now=undefined;; \
         *) now=;; esac; [ \"$now\" = {metered} ] && exit 0; sleep 0.3; done\n\
         echo \"downloads in the background: the Wi-Fi did not become {}\"; exit 1",
        if on { "" } else { ours },
        HUNGRY.join(" "),
        if on { "a metered one" } else { "an ordinary one" },
    )
}

/// Android keeps identifiers in memory and writes them out again, so its
/// services stand still while the files are removed. Apps and accounts stay.
pub fn renew(id: &str) -> String {
    let settings = "/data/system/users/0/settings_secure.xml";
    // They would write down what they remember.
    let google = "com.google.android.gms com.google.android.gms.persistent \
                  com.google.process.gservices com.google.process.gapps";
    let script = format!(
        "old=$(stat -c %y {settings}); settings put secure android_id {id}; \
         for i in $(seq 40); do [ \"$(stat -c %y {settings})\" != \"$old\" ] && break; sleep 0.25; done; \
         setprop sys.boot_completed 0; stop; \
         for i in $(seq 40); do pidof system_server {google} >/dev/null || break; sleep 0.25; done; \
         rm -rf /data/system/users/0/settings_ssaid.xml* /data/vendor/mediadrm/*; \
         for app in gms gsf; do cd /data/data/com.google.android.$app || continue; \
         rm -rf shared_prefs/adid_settings.xml shared_prefs/Checkin*.xml \
         shared_prefs/constellation_prefs.xml files/checkin* files/security_token \
         databases/gservices.db*; done; \
         rm -f /data/misc_ce/0/checkin/*; \
         sync; start"
    );
    format!(
        "su 0 sh -c '{script}'; \
         for i in $(seq 160); do [ \"$(getprop sys.boot_completed)\" = 1 ] && break; sleep 0.5; done; \
         now=$(settings get secure android_id); \
         [ \"$now\" = {id} ] || {{ echo \"the identifiers stayed: $now\"; exit 1; }}"
    )
}

/// Everything that runs as root for apps, whatever it does to hide.
const ROOTED: &str = "/sys/fs/cgroup/litedroid";

/// Ends well if apps can become root already, with this version of our program.
pub fn is_root_on(version: &str) -> String {
    format!(
        "[ -x /dev/litedroid/{version}/su -a -x /system_ext/bin/su ] && \
         grep -q '@litedroid-su$' /proc/net/unix"
    )
}

/// Let apps become root with the program in `file`, which was copied there
/// and is taken away again.
///
/// Android's own `su` is in a folder that apps cannot open, and answers only
/// `adb`. So ours is laid over the first folder that apps search for programs
/// and that exists on every phone. Everything is kept in memory: a reboot ends
/// it, and the disk of the phone stays as it was. SELinux goes on working, as
/// its rules for these images let apps talk to what runs as `su`.
pub fn root_on(file: &str, version: &str) -> String {
    let is_on = is_root_on(version);
    format!(
        "su 0 sh -c 'd=/dev/litedroid/{version}; mkdir -p $d {ROOTED} && \
         cat {file} > $d/su && rm -f {file} && chmod -R 755 /dev/litedroid && \
         chcon -R u:object_r:system_file:s0 /dev/litedroid || exit 1; \
         (echo 0 > {ROOTED}/cgroup.procs && exec setsid $d/su --serve) \
         </dev/null >/dev/null 2>&1 & \
         mount -t overlay -o ro,lowerdir=$d:/system_ext/bin overlay /system_ext/bin' && \
         for i in $(seq 20); do {is_on} && exit 0; sleep 0.1; done; \
         echo 'root did not start'; exit 1"
    )
}

/// Take `su` away from apps and end all they still run as root. `file` is
/// there only if switching on was interrupted.
pub fn root_off(file: &str) -> String {
    format!(
        "su 0 sh -c 'while grep -q \" /system_ext/bin overlay \" /proc/mounts; \
         do umount -l /system_ext/bin || exit 1; done; rm -rf /dev/litedroid {file}; \
         [ -d {ROOTED} ] || exit 0; echo 1 > {ROOTED}/cgroup.kill; \
         for i in $(seq 50); do rmdir {ROOTED} 2>/dev/null && exit 0; sleep 0.1; done; \
         echo root is still in use; exit 1'"
    )
}

/// Where Android looks for graphics layers, only in images made for tests.
const LAYERS: &str = "/data/local/debug/gles";

pub fn is_layer_on(name: &str) -> String {
    format!("[ \"$(getprop debug.gles.layers)\" = {name} -a -r {LAYERS}/{name} ]")
}

/// Put the graphics layer from `file` before the driver of every app that
/// starts from now on. A reboot ends it.
pub fn layer_on(file: &str, name: &str) -> String {
    format!(
        "su 0 sh -c 'mkdir -p {LAYERS} && rm -f {LAYERS}/libphone-*.so && \
         cat {file} > {LAYERS}/{name} && rm -f {file} && \
         chmod 755 /data/local/debug {LAYERS} {LAYERS}/{name} && \
         chcon -R u:object_r:system_file:s0 /data/local/debug && \
         setprop debug.gles.layers {name}'"
    )
}

/// Ends well if this version of `wake` works already.
pub fn is_wake_on(version: &str) -> String {
    format!("grep -q '@litedroid-wake-{version}$' /proc/net/unix")
}

/// Start `wake` from `file` in place of an older one.
pub fn wake_on(file: &str, version: &str) -> String {
    let is_on = is_wake_on(version);
    format!(
        "chmod 755 {file}; su 0 sh -c 'pkill -x litedroid-wake; \
         for i in $(seq 20); do pgrep -x litedroid-wake >/dev/null || break; sleep 0.1; done; \
         (echo 0 > /sys/fs/cgroup/cgroup.procs; exec setsid {file} {version}) \
         </dev/null >/dev/null 2>{file}.log &'; \
         for i in $(seq 100); do {is_on} && break; [ -s {file}.log ] && break; sleep 0.1; done; \
         {is_on}; code=$?; [ $code = 0 ] || {{ echo no fast answers from the network; \
         cat {file}.log; }}; rm -f {file} {file}.log; exit $code"
    )
}

/// Tell the battery files what this level means. A phone made by an older
/// version has no such program.
pub fn battery(battery: Battery) -> String {
    let Battery { level, charging } = battery;
    let dress = "/metadata/litedroid/dress";
    format!("su 0 sh -c '[ ! -x {dress} ] || {dress} battery {level} {}'", u8::from(charging))
}

/// What apps may fill on a phone at most, however large it says it is.
pub const FOR_APPS_MB: u64 = 64 << 10;
/// Android stops working without any.
const LEAST_MB: u64 = 1 << 10;

/// Stretch the file system over the whole disk and fill what is too much of it,
/// so that apps find at most `room_mb` free. Neither takes space on the disk of
/// the computer. The shell counts with 32 bits, hence blocks and megabytes.
pub fn storage(room_mb: u64) -> String {
    let room_mb = room_mb.clamp(LEAST_MB, FOR_APPS_MB);
    format!(
        "su 0 sh -c 'room=/data/local/litedroid-room; \
         while read -r dev place _; do [ \"$place\" = /data ] && break; done </proc/1/mounts; \
         part=$(readlink -f $dev); blocks=$(($(cat /sys/class/block/${{part##*/}}/size) / 8)); \
         if [ $(stat -f -c %b /data) -lt $((blocks / 10 * 9)) ]; then \
         mount -o remount,init_itable=1000 /data; said=$(resize2fs $dev 2>&1); code=$?; \
         mount -o remount,noinit_itable /data; \
         [ $code = 0 ] || {{ echo \"the storage did not grow: $said\"; exit 1; }}; fi; \
         have=$(($(stat -c %b $room 2>/dev/null || echo 0) / 2048)); \
         free=$(($(stat -f -c %a /data) / 256 + have)); \
         size=$(($(stat -f -c %b /data) / 256 - {FOR_APPS_MB})); \
         [ $size -ge $((free - {room_mb})) ] || size=$((free - {room_mb})); \
         [ $size -le $((free - {LEAST_MB})) ] || size=$((free - {LEAST_MB})); \
         [ $size -ge 0 ] || size=0; more=$((size - have)); \
         if [ $more -gt 256 ]; then fallocate -l ${{size}}M $room; \
         elif [ $more -lt -256 ]; then truncate -s ${{size}}M $room; fi'"
    )
}

/// Android keeps the ready overlays over reboots, but drops a fabricated one,
/// so this runs at every start and does nothing if all is in place. Android
/// redraws the screen a moment after the command, hence the waiting.
pub fn look(look: &Look) -> Option<String> {
    let mut steps = Vec::new();
    if let Some(model) = &look.emulation {
        let enable = "cmd overlay enable-exclusive --user 0 --category";
        for owner in ["internal", "systemui"] {
            steps.push(format!("{enable} com.android.{owner}.emulation.{model}"));
        }
    }
    if let Some(path) = &look.cutout {
        let name = "com.android.shell:litedroid_cutout";
        steps.push(format!(
            "{{ cmd overlay list --user 0 android | grep -qF '[x] {name}' || \
             {{ cmd overlay fabricate --target android --name litedroid_cutout \
             android:string/config_mainBuiltInDisplayCutout string '{path}' && \
             cmd overlay enable --user 0 {name}; }} && for i in $(seq 20); do \
             dumpsys window displays | grep -q 'DisplayCutout{{insets=Rect(0, [1-9]' && break; \
             sleep 0.3; done; }}"
        ));
    }
    // Only root may create overlays; the images we use allow `su`.
    let script = steps.join(" && ").replace('$', "\\$");
    (!steps.is_empty()).then(|| format!("su 0 sh -c \"{script}\""))
}

/// Changes when the clipboard is filled. Android does not show its text, and
/// Android 14 not even the time: there its service is asked for a description
/// of the content (call 5, in other versions something else), which has it.
pub const CLIPBOARD_STAMP: &str = "if [ \"$(getprop ro.build.version.sdk)\" = 34 ]; then \
     service call clipboard 5 s16 com.android.shell i32 -1 i32 0 i32 0 | cksum | cut -d' ' -f1; \
     else dumpsys clipboard | grep -m1 -oE 'PrimaryClip: .*<[^>]*>' | sed 's/.*<//;s/>.*//'; fi";

/// Wait for a clipboard newer than the one stamped `old`, paste it, and wait
/// until the app on the screen has taken it.
///
/// Letters replaced each other without this: an app may get the text before,
/// or the next one, as one time in 60 it reads the clipboard only after
/// `input` has returned. Where nobody takes text the waiting ends by itself.
pub fn paste(old: &str) -> String {
    // It goes into the script, so nothing but a date and a time may pass.
    let old: String =
        old.chars().filter(|c| c.is_ascii_digit() || matches!(c, '-' | ':' | '.' | ' ')).collect();
    format!(
        "taken() {{ dumpsys appops --op READ_CLIPBOARD | grep -oE '\\[top[^(]*'; }}\n\
         for i in $(seq 40); do [ \"$({CLIPBOARD_STAMP})\" != '{old}' ] && break; sleep 0.05; done\n\
         before=$(taken); input keyevent KEYCODE_PASTE || exit 1\n\
         for i in $(seq 20); do [ \"$(taken)\" != \"$before\" ] && break; sleep 0.02; done; exit 0"
    )
}
