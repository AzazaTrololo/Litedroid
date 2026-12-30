package dev.litedroid.probe;

import android.app.Activity;
import android.app.ActivityManager;
import android.app.usage.StorageStatsManager;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.ServiceConnection;
import android.content.pm.FeatureInfo;
import android.content.pm.PackageManager;
import android.content.res.Configuration;
import android.database.Cursor;
import android.graphics.ImageFormat;
import android.graphics.Rect;
import android.hardware.Sensor;
import android.hardware.SensorEvent;
import android.hardware.SensorEventListener;
import android.hardware.SensorManager;
import android.hardware.camera2.CameraCaptureSession;
import android.hardware.camera2.CameraCharacteristics;
import android.hardware.camera2.CameraDevice;
import android.hardware.camera2.CameraManager;
import android.hardware.camera2.CaptureRequest;
import android.location.Location;
import android.location.LocationListener;
import android.location.LocationManager;
import android.media.AudioAttributes;
import android.media.AudioDeviceInfo;
import android.media.AudioFormat;
import android.media.AudioManager;
import android.media.AudioTrack;
import android.media.Image;
import android.media.ImageReader;
import android.media.MediaDrm;
import android.net.ConnectivityManager;
import android.net.NetworkCapabilities;
import android.net.Uri;
import android.opengl.EGL14;
import android.opengl.EGLConfig;
import android.opengl.EGLContext;
import android.opengl.EGLDisplay;
import android.opengl.EGLSurface;
import android.opengl.GLES30;
import android.os.BatteryManager;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.IBinder;
import android.os.Parcel;
import android.os.StatFs;
import android.os.SystemClock;
import android.os.storage.StorageManager;
import android.provider.Settings;
import android.telephony.TelephonyManager;
import android.util.Log;
import android.view.Display;
import android.view.DisplayCutout;
import android.view.InputDevice;
import android.view.RoundedCorner;
import android.view.WindowInsets;
import android.view.textclassifier.TextClassification;
import android.view.textclassifier.TextClassificationManager;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.NetworkInterface;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Paths;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.List;
import java.util.Locale;
import java.util.TimeZone;
import java.util.UUID;
import java.util.concurrent.BlockingQueue;
import java.util.concurrent.LinkedBlockingQueue;
import java.util.concurrent.TimeUnit;
import org.json.JSONArray;
import org.json.JSONObject;

/**
 * Prints what an ordinary app can learn about the phone, one JSON object per section.
 * Only public API is used, because that is what the tested apps use.
 */
public class Probe extends Activity {
    private static final String ANSWERS = "answers";
    private static final long COLLECT_MS = 4000;
    /** The receiver warms up for 3.5 s after it is switched on, longer on a busy phone. */
    private static final long FIRST_FIX_MS = 15000;

    private HandlerThread thread;
    private Handler background;
    private Thread recognition;
    private int unfinished = 2;

    interface Section {
        JSONObject read() throws Exception;
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        deleteFile(ANSWERS);
        thread = new HandlerThread("probe");
        thread.start();
        background = new Handler(thread.getLooper());
    }

    @Override
    public void onAttachedToWindow() {
        super.onAttachedToWindow();
        print("build", this::build);
        print("screen", this::screen);
        print("input", this::input);
        print("features", this::features);
        background.post(() -> print("storage", this::storage));
        background.post(() -> print("battery", this::battery));
        background.post(() -> print("audio", this::audio));
        print("sim", this::sim);
        print("network", this::network);
        print("locale", this::locale);
        background.post(() -> print("ids", this::ids));
        background.post(() -> print("root", this::root));
        background.post(() -> print("gpu", Probe::gpu));
        // Its own thread, as nobody answers for a minute if the service is missing.
        recognition = new Thread(() -> print("text", this::text));
        recognition.start();
        background.post(this::collectLocation);
        background.post(this::collectSensors);
        background.post(this::collectCamera);
        background.postDelayed(this::finishPart, COLLECT_MS + 1500);
    }

    /** Runs on the background thread: once for the location, once for all the rest. */
    private void finishPart() {
        if (--unfinished > 0) {
            return;
        }
        try {
            recognition.join(5000);
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
        }
        print("done", JSONObject::new);
        thread.quitSafely();
        finish();
    }

    private void print(String name, Section section) {
        JSONObject out;
        try {
            out = section.read();
        } catch (Exception e) {
            out = new JSONObject(Collections.singletonMap("error", e.toString()));
        }
        Log.i("LITEPROBE", name + " " + out);
        // Android throws lines away when its log is busy, and tells nobody.
        synchronized (ANSWERS) {
            try (OutputStream file = openFileOutput(ANSWERS, MODE_APPEND)) {
                file.write((name + " " + out + "\n").getBytes(StandardCharsets.UTF_8));
            } catch (IOException e) {
                Log.e("LITEPROBE", "no file", e);
            }
        }
    }

    private JSONObject build() throws Exception {
        ActivityManager manager = getSystemService(ActivityManager.class);
        ActivityManager.MemoryInfo memory = new ActivityManager.MemoryInfo();
        manager.getMemoryInfo(memory);
        JSONArray partitions = new JSONArray();
        for (Build.Partition part : Build.getFingerprintedPartitions()) {
            partitions.put(part.getName() + "=" + part.getFingerprint());
        }
        return new JSONObject()
            .put("brand", Build.BRAND)
            .put("manufacturer", Build.MANUFACTURER)
            .put("model", Build.MODEL)
            .put("product", Build.PRODUCT)
            .put("device", Build.DEVICE)
            .put("board", Build.BOARD)
            .put("bootloader", Build.BOOTLOADER)
            .put("radio", Build.getRadioVersion())
            .put("hardware", Build.HARDWARE)
            .put("soc", Build.SOC_MANUFACTURER + " " + Build.SOC_MODEL)
            .put("display", Build.DISPLAY)
            .put("fingerprint", Build.FINGERPRINT)
            .put("partitions", partitions)
            .put("type", Build.TYPE + "/" + Build.TAGS)
            .put("sdk", Build.VERSION.SDK_INT)
            .put("release", Build.VERSION.RELEASE)
            .put("patch", Build.VERSION.SECURITY_PATCH)
            .put("abis", new JSONArray(Arrays.asList(Build.SUPPORTED_ABIS)))
            .put("cores", Runtime.getRuntime().availableProcessors())
            .put("ram_mb", memory.totalMem / 1048576)
            .put("sold_ram", memory.advertisedMem)
            .put("cpu_khz", speed())
            .put("heap_mb", manager.getMemoryClass())
            .put("large_heap_mb", manager.getLargeMemoryClass())
            .put("low_ram", manager.isLowRamDevice());
    }

    private String speed() {
        try (InputStream file = Files.newInputStream(
                Paths.get("/sys/devices/system/cpu/cpu0/cpufreq/cpuinfo_max_freq"))) {
            return new String(file.readAllBytes(), StandardCharsets.UTF_8).trim();
        } catch (IOException e) {
            return "hidden";
        }
    }

    /** Where sound may go, and where that of a call goes by itself. */
    private JSONObject audio() throws Exception {
        AudioManager manager = getSystemService(AudioManager.class);
        JSONArray outputs = new JSONArray();
        for (AudioDeviceInfo device : manager.getDevices(AudioManager.GET_DEVICES_OUTPUTS)) {
            outputs.put(device.getType());
        }
        JSONArray inputs = new JSONArray();
        for (AudioDeviceInfo device : manager.getDevices(AudioManager.GET_DEVICES_INPUTS)) {
            inputs.put(device.getType());
        }
        JSONObject out = new JSONObject().put("outputs", outputs).put("inputs", inputs);
        for (int usage : new int[] {
                AudioAttributes.USAGE_MEDIA, AudioAttributes.USAGE_VOICE_COMMUNICATION}) {
            AudioTrack track = new AudioTrack.Builder()
                .setAudioAttributes(new AudioAttributes.Builder().setUsage(usage).build())
                .setAudioFormat(new AudioFormat.Builder().setSampleRate(48000)
                    .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                    .setChannelMask(AudioFormat.CHANNEL_OUT_MONO).build())
                .setBufferSizeInBytes(48000).build();
            track.play();
            track.write(new byte[48000], 0, 48000);
            Thread.sleep(300);
            AudioDeviceInfo routed = track.getRoutedDevice();
            out.put(usage == AudioAttributes.USAGE_MEDIA ? "music" : "call",
                routed == null ? 0 : routed.getType());
            out.put("played", track.getPlaybackHeadPosition());
            track.release();
        }
        return out;
    }

    private JSONObject screen() throws Exception {
        Rect bounds = getWindowManager().getMaximumWindowMetrics().getBounds();
        Display display = getDisplay();
        JSONArray rates = new JSONArray();
        for (Display.Mode mode : display.getSupportedModes()) {
            rates.put((double) mode.getRefreshRate());
        }
        DisplayCutout cutout = display.getCutout();
        JSONArray cutouts = new JSONArray();
        if (cutout != null) {
            for (Rect rect : cutout.getBoundingRects()) {
                cutouts.put(rect.toShortString());
            }
        }
        WindowInsets insets = getWindow().getDecorView().getRootWindowInsets();
        RoundedCorner corner = insets.getRoundedCorner(RoundedCorner.POSITION_TOP_LEFT);
        return new JSONObject()
            .put("width", bounds.width())
            .put("height", bounds.height())
            .put("density", getResources().getConfiguration().densityDpi)
            .put("dpi", (double) getResources().getDisplayMetrics().xdpi)
            .put("refresh_hz", (double) display.getRefreshRate())
            .put("supported_hz", rates)
            .put("cutout", cutouts)
            .put("corner_radius", corner == null ? 0 : corner.getRadius());
    }

    /** As a file manager and as Android's settings count it. */
    private JSONObject storage() throws Exception {
        StatFs files = new StatFs(getFilesDir().getPath());
        StorageStatsManager all = getSystemService(StorageStatsManager.class);
        return new JSONObject()
            .put("total", files.getTotalBytes())
            .put("free", files.getAvailableBytes())
            .put("sold_as", all.getTotalBytes(StorageManager.UUID_DEFAULT))
            .put("said_free", all.getFreeBytes(StorageManager.UUID_DEFAULT));
    }

    private JSONObject input() throws Exception {
        Configuration now = getResources().getConfiguration();
        JSONArray devices = new JSONArray();
        for (int id : InputDevice.getDeviceIds()) {
            InputDevice device = InputDevice.getDevice(id);
            devices.put(device.getName() + " " + Integer.toHexString(device.getSources())
                + " keyboard " + device.getKeyboardType());
        }
        return new JSONObject()
            .put("keyboard", now.keyboard)
            .put("navigation", now.navigation)
            .put("touchscreen", now.touchscreen)
            .put("devices", devices);
    }

    private JSONObject features() throws Exception {
        JSONArray names = new JSONArray();
        for (FeatureInfo feature : getPackageManager().getSystemAvailableFeatures()) {
            if (feature.name != null) {
                names.put(feature.name);
            }
        }
        return new JSONObject().put("names", names);
    }

    private JSONObject battery() throws Exception {
        Intent now = registerReceiver(null, new IntentFilter(Intent.ACTION_BATTERY_CHANGED));
        BatteryManager manager = getSystemService(BatteryManager.class);
        JSONArray currents = new JSONArray();
        for (int time = 0; time < 6; time++) {
            currents.put(manager.getLongProperty(BatteryManager.BATTERY_PROPERTY_CURRENT_NOW));
            Thread.sleep(100);
        }
        return new JSONObject()
            .put("currents", currents)
            .put("counter", manager.getLongProperty(BatteryManager.BATTERY_PROPERTY_CHARGE_COUNTER))
            .put("current", manager.getLongProperty(BatteryManager.BATTERY_PROPERTY_CURRENT_NOW))
            .put("capacity", capacity())
            .put("level", now.getIntExtra(BatteryManager.EXTRA_LEVEL, -1))
            .put("status", now.getIntExtra(BatteryManager.EXTRA_STATUS, -1))
            .put("plugged", now.getIntExtra(BatteryManager.EXTRA_PLUGGED, -1))
            .put("health", now.getIntExtra(BatteryManager.EXTRA_HEALTH, -1))
            .put("temperature", now.getIntExtra(BatteryManager.EXTRA_TEMPERATURE, -1))
            .put("voltage", now.getIntExtra(BatteryManager.EXTRA_VOLTAGE, -1))
            .put("technology", now.getStringExtra(BatteryManager.EXTRA_TECHNOLOGY))
            .put("charging", getSystemService(BatteryManager.class).isCharging());
    }

    /** Not for apps, but those that describe phones all look here. */
    private String capacity() {
        try {
            Class<?> profile = Class.forName("com.android.internal.os.PowerProfile");
            Object made = profile.getConstructor(Context.class).newInstance(this);
            return String.valueOf(profile.getMethod("getBatteryCapacity").invoke(made));
        } catch (ReflectiveOperationException e) {
            return "hidden";
        }
    }

    private JSONObject sim() throws Exception {
        TelephonyManager phone = getSystemService(TelephonyManager.class);
        JSONObject out = new JSONObject()
            .put("state", phone.getSimState())
            .put("sim_operator", phone.getSimOperator())
            .put("sim_operator_name", phone.getSimOperatorName())
            .put("sim_country", phone.getSimCountryIso())
            .put("network_operator", phone.getNetworkOperator())
            .put("network_operator_name", phone.getNetworkOperatorName())
            .put("network_country", phone.getNetworkCountryIso())
            .put("roaming", phone.isNetworkRoaming());
        if (granted(android.Manifest.permission.READ_PHONE_STATE)) {
            out.put("data_type", phone.getDataNetworkType()).put("voice_type", phone.getVoiceNetworkType());
        }
        if (granted(android.Manifest.permission.READ_PHONE_NUMBERS)) {
            out.put("number", phone.getLine1Number());
        }
        return out.put("signal", phone.getSignalStrength() == null
            ? JSONObject.NULL : phone.getSignalStrength().getLevel());
    }

    private JSONObject network() throws Exception {
        ConnectivityManager manager = getSystemService(ConnectivityManager.class);
        NetworkCapabilities now = manager.getNetworkCapabilities(manager.getActiveNetwork());
        JSONObject out = new JSONObject().put("connected", now != null);
        if (now != null) {
            out.put("cellular", now.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR))
                .put("wifi", now.hasTransport(NetworkCapabilities.TRANSPORT_WIFI))
                .put("validated", now.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED))
                .put("metered", manager.isActiveNetworkMetered())
                .put("down_kbps", now.getLinkDownstreamBandwidthKbps());
        }
        return out;
    }

    private JSONObject locale() throws Exception {
        return new JSONObject()
            .put("language", Locale.getDefault().toLanguageTag())
            .put("timezone", TimeZone.getDefault().getID());
    }

    /** Everything that could tell one phone from another of the same model. */
    /** Apps start `su` like any program and write commands to it. */
    private JSONObject root() throws Exception {
        Process su;
        try {
            su = new ProcessBuilder("su").start();
        } catch (IOException noSuchProgram) {
            return new JSONObject().put("uid", "none");
        }
        try (OutputStream input = su.getOutputStream()) {
            input.write("id -u; echo complaint >&2; cat /data/system/packages.list | wc -l; exit 7\n".getBytes());
        } catch (IOException refused) {
            // Then it has ended already and tells why.
        }
        String[] lines = text(su.getInputStream()).split("\\s+");
        JSONObject seen = new JSONObject().put("uid", lines[0].isEmpty() ? "none" : lines[0]);
        seen.put("private_lines", lines.length > 1 ? lines[1] : "").put("errors", text(su.getErrorStream()).trim());
        seen.put("code", su.waitFor());
        Process words = new ProcessBuilder("su", "-c", "echo $((6 * 7)); sleep 30").start();
        byte[] answer = new byte[2];
        int count = words.getInputStream().read(answer);
        // The command has to end with the program that asked for it.
        words.destroy();
        return seen.put("words", count > 0 ? new String(answer, 0, count) : "");
    }

    /** What the driver says, and whether it really draws. */
    private static JSONObject gpu() throws Exception {
        EGLDisplay display = EGL14.eglGetDisplay(EGL14.EGL_DEFAULT_DISPLAY);
        int[] numbers = new int[2];
        EGL14.eglInitialize(display, numbers, 0, numbers, 1);
        EGLConfig[] configs = new EGLConfig[1];
        int[] wanted = {EGL14.EGL_SURFACE_TYPE, EGL14.EGL_PBUFFER_BIT, EGL14.EGL_RENDERABLE_TYPE,
            EGL14.EGL_OPENGL_ES2_BIT, EGL14.EGL_RED_SIZE, 8, EGL14.EGL_NONE};
        EGL14.eglChooseConfig(display, wanted, 0, configs, 0, 1, numbers, 0);
        EGLContext context = EGL14.eglCreateContext(display, configs[0], EGL14.EGL_NO_CONTEXT,
            new int[] {EGL14.EGL_CONTEXT_CLIENT_VERSION, 3, EGL14.EGL_NONE}, 0);
        EGLSurface surface = EGL14.eglCreatePbufferSurface(display, configs[0],
            new int[] {EGL14.EGL_WIDTH, 4, EGL14.EGL_HEIGHT, 4, EGL14.EGL_NONE}, 0);
        EGL14.eglMakeCurrent(display, surface, surface, context);
        GLES30.glClearColor(1, 0, 1, 1);
        GLES30.glClear(GLES30.GL_COLOR_BUFFER_BIT);
        ByteBuffer pixel = ByteBuffer.allocateDirect(4);
        GLES30.glReadPixels(0, 0, 1, 1, GLES30.GL_RGBA, GLES30.GL_UNSIGNED_BYTE, pixel);
        JSONObject out = new JSONObject()
            .put("vendor", GLES30.glGetString(GLES30.GL_VENDOR))
            .put("renderer", GLES30.glGetString(GLES30.GL_RENDERER))
            .put("version", GLES30.glGetString(GLES30.GL_VERSION))
            .put("language", GLES30.glGetString(GLES30.GL_SHADING_LANGUAGE_VERSION))
            .put("draws", pixel.getInt(0) == 0xff00ffff);
        EGL14.eglMakeCurrent(display, EGL14.EGL_NO_SURFACE, EGL14.EGL_NO_SURFACE,
            EGL14.EGL_NO_CONTEXT);
        EGL14.eglDestroySurface(display, surface);
        EGL14.eglDestroyContext(display, context);
        return out;
    }

    private static String text(InputStream stream) throws IOException {
        ByteArrayOutputStream bytes = new ByteArrayOutputStream();
        byte[] part = new byte[4096];
        for (int count; (count = stream.read(part)) > 0; ) {
            bytes.write(part, 0, count);
        }
        return bytes.toString();
    }

    private JSONObject ids() throws Exception {
        TelephonyManager phone = getSystemService(TelephonyManager.class);
        JSONObject out = new JSONObject()
            .put("android_id", Settings.Secure.getString(getContentResolver(), Settings.Secure.ANDROID_ID))
            .put("name", Settings.Global.getString(getContentResolver(), Settings.Global.DEVICE_NAME));
        attempt(out, "serial", Build::getSerial);
        attempt(out, "imei", phone::getImei);
        attempt(out, "iccid", phone::getSimSerialNumber);
        attempt(out, "imsi", phone::getSubscriberId);
        attempt(out, "number", phone::getLine1Number);
        attempt(out, "widevine", () -> widevine());
        attempt(out, "advertising", this::advertising);
        attempt(out, "google", this::google);
        for (NetworkInterface card : Collections.list(NetworkInterface.getNetworkInterfaces())) {
            byte[] address = card.getHardwareAddress();
            if (address != null) {
                out.put("mac_" + card.getName(), hex(address));
            }
        }
        return out;
    }

    private interface Reading {
        String read() throws Exception;
    }

    private static void attempt(JSONObject out, String name, Reading reading) throws Exception {
        try {
            String value = reading.read();
            out.put(name, value == null ? JSONObject.NULL : value);
        } catch (SecurityException e) {
            out.put(name, "hidden");
        } catch (Exception e) {
            out.put(name, "error: " + e);
        }
    }

    /** The number Google's servers gave to this phone, or null before that. */
    private String google() {
        Uri settings = Uri.parse("content://com.google.android.gsf.gservices");
        String[] wanted = {"android_id"};
        try (Cursor rows = getContentResolver().query(settings, null, null, wanted, null)) {
            return rows != null && rows.moveToFirst() ? rows.getString(1) : null;
        }
    }

    private static String widevine() throws Exception {
        MediaDrm drm = new MediaDrm(new UUID(0xEDEF8BA979D64ACEL, 0xA3C827DCD51D21EDL));
        try {
            return hex(drm.getPropertyByteArray(MediaDrm.PROPERTY_DEVICE_UNIQUE_ID));
        } finally {
            drm.close();
        }
    }

    private static String hex(byte[] bytes) {
        StringBuilder text = new StringBuilder();
        for (byte one : bytes) {
            text.append(String.format("%02x", one));
        }
        return text.toString();
    }

    /** What the library of Google Play services does, without the library. */
    private String advertising() throws Exception {
        BlockingQueue<IBinder> bound = new LinkedBlockingQueue<>();
        ServiceConnection connection = new ServiceConnection() {
            @Override
            public void onServiceConnected(ComponentName name, IBinder service) {
                bound.add(service);
            }

            @Override
            public void onServiceDisconnected(ComponentName name) {
            }
        };
        Intent intent = new Intent("com.google.android.gms.ads.identifier.service.START")
            .setPackage("com.google.android.gms");
        if (!bindService(intent, Context.BIND_AUTO_CREATE, Runnable::run, connection)) {
            return null;
        }
        Parcel question = Parcel.obtain();
        Parcel answer = Parcel.obtain();
        try {
            IBinder service = bound.poll(5, TimeUnit.SECONDS);
            if (service == null) {
                return null;
            }
            question.writeInterfaceToken(
                "com.google.android.gms.ads.identifier.internal.IAdvertisingIdService");
            service.transact(1, question, answer, 0);
            answer.readException();
            return answer.readString();
        } finally {
            question.recycle();
            answer.recycle();
            unbindService(connection);
        }
    }

    /** What Android recognises in a text, as used by links and selection menus. */
    private JSONObject text() throws Exception {
        TextClassification found = getSystemService(TextClassificationManager.class)
            .getTextClassifier().classifyText("Call +380441234567", 5, 18, null);
        return new JSONObject()
            .put("recognised", found.getEntityCount() > 0 ? found.getEntity(0) : "nothing");
    }

    private void collectLocation() {
        LocationManager manager = getSystemService(LocationManager.class);
        List<Location> points = new ArrayList<>();
        if (!granted(android.Manifest.permission.ACCESS_FINE_LOCATION)) {
            print("location", () -> new JSONObject().put("error", "no permission"));
            finishPart();
            return;
        }
        LocationListener listener = points::add;
        manager.requestLocationUpdates(
            LocationManager.GPS_PROVIDER, 200, 0, listener, thread.getLooper());
        waitForLocation(manager, listener, points, SystemClock.elapsedRealtime());
    }

    private void waitForLocation(
            LocationManager manager, LocationListener listener, List<Location> points, long start) {
        long waited = SystemClock.elapsedRealtime() - start;
        if (points.size() < 2 && waited < FIRST_FIX_MS) {
            background.postDelayed(
                () -> waitForLocation(manager, listener, points, start), 200);
            return;
        }
        manager.removeUpdates(listener);
        print("location", () -> {
            JSONObject out = new JSONObject().put("fixes", points.size()).put("waited_ms", waited);
            if (!points.isEmpty()) {
                Location last = points.get(points.size() - 1);
                out.put("latitude", last.getLatitude()).put("longitude", last.getLongitude())
                    .put("altitude", last.getAltitude()).put("speed", (double) last.getSpeed())
                    .put("bearing", (double) last.getBearing())
                    .put("accuracy", (double) last.getAccuracy())
                    .put("mock", last.isMock())
                    .put("age_ms", (SystemClock.elapsedRealtimeNanos()
                        - last.getElapsedRealtimeNanos()) / 1000000);
            }
            return out;
        });
        finishPart();
    }

    private void collectSensors() {
        SensorManager manager = getSystemService(SensorManager.class);
        JSONArray names = new JSONArray();
        List<String> numbers = new ArrayList<>();
        for (Sensor sensor : manager.getSensorList(Sensor.TYPE_ALL)) {
            String name = sensor.getName() + " / " + sensor.getVendor();
            names.put(name);
            numbers.add(sensor.getMaximumRange() + " " + sensor.getResolution() + " "
                + sensor.getMinDelay());
        }
        print("sensor_list", () -> new JSONObject().put("sensors", names)
            .put("numbers", new JSONArray(numbers)));
        watch(manager, Sensor.TYPE_ACCELEROMETER, "accelerometer");
        watch(manager, Sensor.TYPE_GYROSCOPE, "gyroscope");
        watch(manager, Sensor.TYPE_MAGNETIC_FIELD, "magnetic");
        watch(manager, Sensor.TYPE_LIGHT, "light");
        watch(manager, Sensor.TYPE_PRESSURE, "pressure");
    }

    private void watch(SensorManager manager, int type, String name) {
        Sensor sensor = manager.getDefaultSensor(type);
        if (sensor == null) {
            print(name, () -> new JSONObject().put("error", "no sensor"));
            return;
        }
        List<float[]> samples = new ArrayList<>();
        SensorEventListener listener = new SensorEventListener() {
            @Override public void onSensorChanged(SensorEvent event) {
                samples.add(event.values.clone());
            }
            @Override public void onAccuracyChanged(Sensor changed, int accuracy) {}
        };
        manager.registerListener(listener, sensor, SensorManager.SENSOR_DELAY_GAME, background);
        background.postDelayed(() -> {
            manager.unregisterListener(listener);
            print(name, () -> {
                JSONObject out = new JSONObject().put("samples", samples.size());
                if (samples.isEmpty()) {
                    return out;
                }
                int axes = Math.min(3, samples.get(0).length);
                JSONArray mean = new JSONArray();
                JSONArray spread = new JSONArray();
                for (int axis = 0; axis < axes; axis++) {
                    double sum = 0;
                    double squares = 0;
                    for (float[] sample : samples) {
                        sum += sample[axis];
                        squares += (double) sample[axis] * sample[axis];
                    }
                    double average = sum / samples.size();
                    mean.put(average);
                    spread.put(Math.sqrt(Math.max(0, squares / samples.size() - average * average)));
                }
                return out.put("mean", mean).put("spread", spread);
            });
        }, COLLECT_MS);
    }

    private void collectCamera() {
        CameraManager manager = getSystemService(CameraManager.class);
        try {
            JSONArray cameras = new JSONArray();
            String back = null;
            for (String id : manager.getCameraIdList()) {
                CameraCharacteristics about = manager.getCameraCharacteristics(id);
                boolean isBack = about.get(CameraCharacteristics.LENS_FACING)
                    == CameraCharacteristics.LENS_FACING_BACK;
                Rect size = about.get(CameraCharacteristics.SENSOR_INFO_ACTIVE_ARRAY_SIZE);
                cameras.put(id + (isBack ? " back " : " front ") + size.toShortString());
                back = isBack && back == null ? id : back;
            }
            print("cameras", () -> new JSONObject().put("list", cameras));
            if (back != null && granted(android.Manifest.permission.CAMERA)) {
                capture(manager, back);
            }
        } catch (Exception e) {
            print("camera", () -> new JSONObject().put("error", e.toString()));
        }
    }

    /** Average brightness and colour of the four quarters of a frame: enough to recognise a test image. */
    private void capture(CameraManager manager, String id) throws Exception {
        ImageReader reader = ImageReader.newInstance(640, 480, ImageFormat.YUV_420_888, 3);
        int[] frames = {0};
        reader.setOnImageAvailableListener(source -> {
            Image image = source.acquireLatestImage();
            if (image == null) {
                return;
            }
            // The first frames are often black while exposure settles.
            if (++frames[0] == 20) {
                print("camera", () -> new JSONObject().put("quarters", quarters(image)));
            }
            image.close();
        }, background);
        manager.openCamera(id, new CameraDevice.StateCallback() {
            @Override public void onOpened(CameraDevice camera) {
                try {
                    CaptureRequest.Builder request =
                        camera.createCaptureRequest(CameraDevice.TEMPLATE_PREVIEW);
                    request.addTarget(reader.getSurface());
                    camera.createCaptureSession(Collections.singletonList(reader.getSurface()),
                        new CameraCaptureSession.StateCallback() {
                            @Override public void onConfigured(CameraCaptureSession session) {
                                try {
                                    session.setRepeatingRequest(request.build(), null, background);
                                } catch (Exception e) {
                                    print("camera", () -> new JSONObject().put("error", e.toString()));
                                }
                            }
                            @Override public void onConfigureFailed(CameraCaptureSession session) {
                                print("camera", () -> new JSONObject().put("error", "configure failed"));
                            }
                        }, background);
                    background.postDelayed(camera::close, COLLECT_MS);
                } catch (Exception e) {
                    print("camera", () -> new JSONObject().put("error", e.toString()));
                }
            }
            @Override public void onDisconnected(CameraDevice camera) {
                camera.close();
            }
            @Override public void onError(CameraDevice camera, int error) {
                camera.close();
                print("camera", () -> new JSONObject().put("error", "code " + error));
            }
        }, background);
    }

    private static JSONArray quarters(Image image) {
        JSONArray out = new JSONArray();
        int width = image.getWidth();
        int height = image.getHeight();
        for (int quarter = 0; quarter < 4; quarter++) {
            int left = (quarter % 2) * width / 2;
            int top = (quarter / 2) * height / 2;
            long[] sums = new long[3];
            int count = 0;
            for (int y = top + 8; y < top + height / 2 - 8; y += 8) {
                for (int x = left + 8; x < left + width / 2 - 8; x += 8) {
                    for (int plane = 0; plane < 3; plane++) {
                        Image.Plane data = image.getPlanes()[plane];
                        ByteBuffer pixels = data.getBuffer();
                        int scale = plane == 0 ? 1 : 2;
                        sums[plane] += pixels.get(
                            y / scale * data.getRowStride() + x / scale * data.getPixelStride()) & 0xff;
                    }
                    count++;
                }
            }
            out.put("Y" + sums[0] / count + " U" + sums[1] / count + " V" + sums[2] / count);
        }
        return out;
    }

    private boolean granted(String permission) {
        return checkSelfPermission(permission) == PackageManager.PERMISSION_GRANTED;
    }
}
