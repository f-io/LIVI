// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

package dev.fio.livi;

import android.Manifest;
import android.app.NativeActivity;
import android.app.PendingIntent;
import android.content.ActivityNotFoundException;
import android.content.BroadcastReceiver;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.PackageInstaller;
import android.content.res.Configuration;
import android.graphics.PixelFormat;
import android.graphics.Rect;
import android.media.AudioManager;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.FileUtils;
import android.provider.Settings;
import android.util.DisplayMetrics;
import android.util.Log;
import android.util.SparseArray;
import android.view.Display;
import android.view.KeyEvent;
import android.view.Surface;
import android.view.SurfaceControl;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.widget.FrameLayout;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.Objects;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.function.BooleanSupplier;
import org.freedesktop.gstreamer.GStreamer;

public class LiviActivity extends NativeActivity {
    private static final float MM_PER_INCH = 25.4f;
    private static final int PERMISSIONS_REQUEST = 2;
    private static final long CONSENT_WAIT_MS = 120_000;
    private static final long CONSENT_POLL_MS = 500;
    private static final int PICK_REQUEST = 3;
    private static final String INSTALLED = "dev.fio.livi.INSTALLED";

    private static final SparseArray<double[]> OPEN_PLANES = new SparseArray<>();
    private static final AtomicInteger LAST_PLANE = new AtomicInteger();

    private final SparseArray<SurfaceView> planes = new SparseArray<>();
    private FrameLayout stage;
    private volatile boolean kiosk;
    private LiviMedia mediaSession;

    static {
        System.loadLibrary("gstreamer_android");
        System.loadLibrary("livi");
    }

    private static native void key(int keycode, int scancode, int typed, boolean down, boolean repeat);

    static native void media(int control);

    static native void seekStep(int steps);

    static native void publish(String json);

    private static native void surface(int plane, Surface surface);

    private static native void screen(int widthPx, int heightPx, float widthMm, float heightMm);

    private static native void picked(String path);

    private static native void bluetoothAddress(String address);

    @Override
    protected void onCreate(Bundle state) {
        try {
            GStreamer.init(this);
        } catch (Exception e) {
            Log.w("livi", "[gst] " + e);
        }
        Display display = Build.VERSION.SDK_INT >= Build.VERSION_CODES.R
                ? getDisplay()
                : getWindowManager().getDefaultDisplay();
        Display.Mode mode = display.getMode();
        DisplayMetrics metrics = getResources().getDisplayMetrics();
        int width = mode.getPhysicalWidth();
        int height = mode.getPhysicalHeight();
        screen(width, height, width / metrics.xdpi * MM_PER_INCH, height / metrics.ydpi * MM_PER_INCH);
        bluetoothAddress(LiviBluetooth.address(this));
        super.onCreate(state);
        LiviNight.start(this);
        getWindow().setFormat(PixelFormat.TRANSLUCENT);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        List<String> wanted = new ArrayList<>(Arrays.asList(LiviBluetooth.PERMISSIONS));
        wanted.addAll(Arrays.asList(LiviHotspot.PERMISSIONS));
        for (String permission : LiviLocation.PERMISSIONS) {
            if (!wanted.contains(permission)) {
                wanted.add(permission);
            }
        }
        wanted.add(Manifest.permission.RECORD_AUDIO);
        wanted.addAll(Arrays.asList(LiviMedia.PERMISSIONS));
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.CINNAMON_BUN) {
            wanted.add(Manifest.permission.ACCESS_LOCAL_NETWORK);
        }
        requestPermissions(wanted.toArray(new String[0]), PERMISSIONS_REQUEST);
        LiviLocation.start(this);
        stage = new FrameLayout(this);
        stage.addOnLayoutChangeListener((v, l, t, r, b, ol, ot, or, ob) -> {
            for (int i = 0; i < planes.size(); i++) {
                place(planes.valueAt(i));
            }
        });
        addContentView(stage, new ViewGroup.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        for (int i = 0; i < OPEN_PLANES.size(); i++) {
            addPlane(OPEN_PLANES.keyAt(i), OPEN_PLANES.valueAt(i));
        }
        mediaSession = new LiviMedia(this);
        LiviPlayback.start(this);
    }

    @Override
    protected void onDestroy() {
        LiviLocation.stop();
        LiviNight.stop();
        if (mediaSession != null) {
            mediaSession.release();
        }
        super.onDestroy();
    }

    private int plane(int rank) {
        int id = LAST_PLANE.incrementAndGet();
        runOnUiThread(() -> {
            double[] at = {rank, 0, 0, 0, 0, 0, 0, 1};
            OPEN_PLANES.put(id, at);
            addPlane(id, at);
        });
        return id;
    }

    private void addPlane(int id, double[] at) {
        SurfaceView view = new SurfaceView(this);
        view.setTag(at);
        view.setAlpha((float) at[7]);
        view.setZOrderMediaOverlay(at[0] > 0);
        view.getHolder().addCallback(new SurfaceHolder.Callback() {
            @Override
            public void surfaceCreated(SurfaceHolder holder) {
                reveal(view);
            }

            @Override
            public void surfaceChanged(SurfaceHolder holder, int format, int width, int height) {
                surface(id, holder.getSurface());
            }

            @Override
            public void surfaceDestroyed(SurfaceHolder holder) {
                surface(id, null);
            }
        });
        int index = 0;
        while (index < stage.getChildCount() && ((double[]) stage.getChildAt(index).getTag())[0] <= at[0]) {
            index++;
        }
        stage.addView(view, index, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        planes.put(id, view);
    }

    private void planeShown(int id, boolean shown) {
        runOnUiThread(() -> {
            double[] at = OPEN_PLANES.get(id);
            if (at != null) {
                at[7] = shown ? 1 : 0;
            }
            SurfaceView view = planes.get(id);
            if (view != null) {
                view.setAlpha(shown ? 1f : 0f);
                reveal(view);
            }
        });
    }

    private static void reveal(SurfaceView view) {
        SurfaceControl control = view.getSurfaceControl();
        if (control != null && control.isValid()) {
            new SurfaceControl.Transaction().setAlpha(control, view.getAlpha()).apply();
        }
    }

    private void planePlace(int id, double cropL, double cropT, double visW, double visH, double tierW, double tierH) {
        runOnUiThread(() -> {
            double[] at = OPEN_PLANES.get(id);
            if (at == null) {
                return;
            }
            at[1] = cropL;
            at[2] = cropT;
            at[3] = visW;
            at[4] = visH;
            at[5] = tierW;
            at[6] = tierH;
            SurfaceView view = planes.get(id);
            if (view != null) {
                place(view);
            }
        });
    }

    private void planeGone(int id) {
        runOnUiThread(() -> {
            OPEN_PLANES.remove(id);
            SurfaceView view = planes.get(id);
            if (view != null) {
                planes.remove(id);
                stage.removeView(view);
            }
        });
    }

    private void place(SurfaceView view) {
        double[] at = (double[]) view.getTag();
        double ww = stage.getWidth();
        double wh = stage.getHeight();
        FrameLayout.LayoutParams p = (FrameLayout.LayoutParams) view.getLayoutParams();
        int width = ViewGroup.LayoutParams.MATCH_PARENT;
        int height = ViewGroup.LayoutParams.MATCH_PARENT;
        int left = 0;
        int top = 0;
        Rect clip = null;
        if (ww > 0 && wh > 0 && at[3] > 0 && at[4] > 0 && at[5] > 0 && at[6] > 0) {
            double scale = Math.min(ww / at[3], wh / at[4]);
            width = (int) Math.round(at[5] * scale);
            height = (int) Math.round(at[6] * scale);
            left = (int) Math.round((ww - at[3] * scale) / 2 - at[1] * scale);
            top = (int) Math.round((wh - at[4] * scale) / 2 - at[2] * scale);
            clip = new Rect(
                    (int) Math.round(at[1] * scale),
                    (int) Math.round(at[2] * scale),
                    (int) Math.round((at[1] + at[3]) * scale),
                    (int) Math.round((at[2] + at[4]) * scale));
        }
        if (!Objects.equals(clip, view.getClipBounds())) {
            view.setClipBounds(clip);
        }
        if (p.width != width || p.height != height || p.leftMargin != left || p.topMargin != top) {
            p.width = width;
            p.height = height;
            p.leftMargin = left;
            p.topMargin = top;
            view.setLayoutParams(p);
        }
    }

    private void kiosk(boolean on) {
        kiosk = on;
        runOnUiThread(this::applyKiosk);
    }

    private void mediaState(boolean playing, boolean audible) {
        runOnUiThread(() -> {
            if (mediaSession != null) {
                mediaSession.setPlaying(playing, audible);
            }
        });
    }

    private void nowPlaying(String title, String artist, String album, long durationMs, byte[] art, int width, int height) {
        runOnUiThread(() -> {
            if (mediaSession != null) {
                mediaSession.setMetadata(title, artist, album, durationMs, art, width, height);
            }
        });
    }

    private void projection(int kind) {
        runOnUiThread(() -> LiviFytKeys.follow(this, kind));
    }

    void wheel(int keyCode) {
        runOnUiThread(() -> {
            key(keyCode, 0, 0, true, false);
            key(keyCode, 0, 0, false, false);
        });
    }

    private float volume() {
        AudioManager audio = getSystemService(AudioManager.class);
        int max = audio == null ? 0 : audio.getStreamMaxVolume(AudioManager.STREAM_MUSIC);
        return max > 0 ? (float) audio.getStreamVolume(AudioManager.STREAM_MUSIC) / max : -1f;
    }

    private void setVolume(float level) {
        AudioManager audio = getSystemService(AudioManager.class);
        if (audio != null) {
            int max = audio.getStreamMaxVolume(AudioManager.STREAM_MUSIC);
            audio.setStreamVolume(AudioManager.STREAM_MUSIC, Math.round(level * max), 0);
        }
    }

    @Override
    public void onWindowFocusChanged(boolean hasFocus) {
        super.onWindowFocusChanged(hasFocus);
        if (hasFocus && kiosk) {
            applyKiosk();
        }
    }

    private void applyKiosk() {
        boolean on = kiosk;
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) {
            getWindow().getDecorView().setSystemUiVisibility(on
                    ? View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY
                            | View.SYSTEM_UI_FLAG_FULLSCREEN
                            | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION
                    : 0);
            return;
        }
        WindowInsetsController bars = getWindow().getInsetsController();
        bars.setSystemBarsBehavior(WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
        if (on) {
            bars.hide(WindowInsets.Type.systemBars());
        } else {
            bars.show(WindowInsets.Type.systemBars());
        }
    }

    private void exit(boolean restart) {
        runOnUiThread(() -> {
            if (restart) {
                startActivity(Intent.makeRestartActivityTask(getComponentName()));
            } else {
                finishAndRemoveTask();
            }
            Runtime.getRuntime().exit(0);
        });
    }

    private boolean bluetoothOn() {
        return LiviBluetooth.on(this);
    }

    private String install(String path) {
        CompletableFuture<String> result = new CompletableFuture<>();
        BroadcastReceiver receiver = new BroadcastReceiver() {
            @Override
            public void onReceive(Context context, Intent intent) {
                int status = intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE);
                if (status == PackageInstaller.STATUS_PENDING_USER_ACTION) {
                    startActivity(Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU
                            ? intent.getParcelableExtra(Intent.EXTRA_INTENT, Intent.class)
                            : intent.getParcelableExtra(Intent.EXTRA_INTENT));
                } else if (status == PackageInstaller.STATUS_SUCCESS) {
                    result.complete(null);
                } else {
                    String message = intent.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE);
                    result.complete(message != null ? message : "install failed with status " + status);
                }
            }
        };
        registerReceiver(receiver, new IntentFilter(INSTALLED), RECEIVER_NOT_EXPORTED);
        try {
            PackageInstaller installer = getPackageManager().getPackageInstaller();
            PackageInstaller.SessionParams params =
                    new PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL);
            params.setAppPackageName(getPackageName());
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                params.setRequireUserAction(PackageInstaller.SessionParams.USER_ACTION_NOT_REQUIRED);
            }
            int id = installer.createSession(params);
            try (PackageInstaller.Session session = installer.openSession(id)) {
                File apk = new File(path);
                try (InputStream in = new FileInputStream(apk);
                        OutputStream out = session.openWrite("livi.apk", 0, apk.length())) {
                    FileUtils.copy(in, out);
                    session.fsync(out);
                }
                Intent done = new Intent(INSTALLED).setPackage(getPackageName());
                session.commit(PendingIntent.getBroadcast(
                                this, id, done, PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_MUTABLE)
                        .getIntentSender());
            }
            return result.get();
        } catch (IOException | ExecutionException e) {
            return e.toString();
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
            return e.toString();
        } finally {
            unregisterReceiver(receiver);
        }
    }

    private void copy(String text) {
        runOnUiThread(() -> getSystemService(ClipboardManager.class)
                .setPrimaryClip(ClipData.newPlainText("LIVI", text)));
    }

    private void pick() {
        runOnUiThread(() -> {
            if (!open(Intent.ACTION_OPEN_DOCUMENT) && !open(Intent.ACTION_GET_CONTENT)) {
                Log.w("livi", "[pick] no file picker installed");
            }
        });
    }

    private boolean open(String action) {
        try {
            startActivityForResult(
                    new Intent(action).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*"), PICK_REQUEST);
            return true;
        } catch (ActivityNotFoundException e) {
            return false;
        }
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        if (request == PICK_REQUEST && result == RESULT_OK && data != null && data.getData() != null) {
            Uri uri = data.getData();
            new Thread(() -> copy(uri)).start();
        }
        if (request == LiviStorage.TREE_REQUEST && result == RESULT_OK && data != null) {
            LiviStorage.granted(this, data);
        }
    }

    private void copy(Uri uri) {
        File picked = new File(getCacheDir(), "picked");
        try (InputStream in = getContentResolver().openInputStream(uri);
                OutputStream out = new FileOutputStream(picked)) {
            if (in == null) {
                throw new IOException("nothing to read at " + uri);
            }
            FileUtils.copy(in, out);
        } catch (IOException e) {
            Log.w("livi", "[pick] " + e);
            return;
        }
        picked(picked.getPath());
    }

    static boolean awaited(BooleanSupplier done) throws InterruptedException {
        long deadline = System.currentTimeMillis() + CONSENT_WAIT_MS;
        while (!done.getAsBoolean()) {
            if (System.currentTimeMillis() > deadline) {
                return false;
            }
            Thread.sleep(CONSENT_POLL_MS);
        }
        return true;
    }

    private boolean bluetooth(String name, boolean carplay, boolean androidAuto) {
        return LiviBluetooth.listen(this, name, carplay, androidAuto);
    }

    private boolean dropPhone(String peer) {
        return LiviBluetooth.drop(peer);
    }

    private String pagePhone(String peer, String uuid) {
        return LiviBluetooth.page(peer, uuid);
    }

    private String[] removable() {
        return LiviStorage.roots(this);
    }

    private String[] sharedFolders() {
        return LiviStorage.folders(this);
    }

    private String[] removableList(String root, String path) {
        return LiviStorage.list(this, root, path);
    }

    private int removableOpen(String root, String path) {
        return LiviStorage.open(this, root, path);
    }

    private String[] hotspot(String name, String passphrase, int frequency) {
        return LiviHotspot.start(this, name, passphrase, frequency);
    }

    private void closeBluetooth() {
        LiviBluetooth.stop();
    }

    private void closeHotspot() {
        LiviHotspot.stop();
    }

    @Override
    public void onRequestPermissionsResult(int request, String[] permissions, int[] results) {
        super.onRequestPermissionsResult(request, permissions, results);
        if (request == PERMISSIONS_REQUEST) {
            LiviLocation.start(this);
        }
        if (request != PERMISSIONS_REQUEST || Settings.canDrawOverlays(this)) {
            return;
        }
        try {
            startActivity(new Intent(Settings.ACTION_MANAGE_OVERLAY_PERMISSION, Uri.parse("package:" + getPackageName())));
        } catch (ActivityNotFoundException e) {
            Log.w("livi", "[boot] " + e);
        }
    }

    private static boolean system(int keyCode) {
        return keyCode == KeyEvent.KEYCODE_VOLUME_UP
                || keyCode == KeyEvent.KEYCODE_VOLUME_DOWN
                || keyCode == KeyEvent.KEYCODE_VOLUME_MUTE;
    }

    @Override
    public void finish() {
        moveTaskToBack(true);
    }

    @Override
    public void onConfigurationChanged(Configuration config) {
        super.onConfigurationChanged(config);
        LiviNight.follow(config);
    }

    @Override
    public boolean dispatchKeyEvent(KeyEvent event) {
        int action = event.getAction();
        if (system(event.getKeyCode())
                || (action != KeyEvent.ACTION_DOWN && action != KeyEvent.ACTION_UP)) {
            return super.dispatchKeyEvent(event);
        }
        key(
                event.getKeyCode(),
                event.getScanCode(),
                event.getUnicodeChar(),
                action == KeyEvent.ACTION_DOWN,
                event.getRepeatCount() > 0);
        return true;
    }
}
