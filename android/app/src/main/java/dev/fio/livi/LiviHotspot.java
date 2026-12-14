// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

package dev.fio.livi;

import android.Manifest;
import android.annotation.SuppressLint;
import android.app.Activity;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.PackageManager;
import android.net.wifi.SoftApConfiguration;
import android.net.wifi.WifiManager;
import android.net.wifi.WifiSsid;
import android.net.wifi.p2p.WifiP2pConfig;
import android.net.wifi.p2p.WifiP2pGroup;
import android.net.wifi.p2p.WifiP2pInfo;
import android.net.wifi.p2p.WifiP2pManager;
import android.os.Build;
import android.os.Handler;
import android.os.HandlerThread;
import android.provider.Settings;
import android.util.Log;
import android.util.SparseIntArray;
import java.lang.reflect.Method;
import java.lang.reflect.Proxy;
import java.net.Inet4Address;
import java.net.InetAddress;
import java.net.NetworkInterface;
import java.net.SocketException;
import java.nio.charset.StandardCharsets;
import java.util.Collections;
import java.util.HashSet;
import java.util.List;
import java.util.Set;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.Executor;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.TimeoutException;
import java.util.function.Consumer;

@SuppressLint("MissingPermission")
final class LiviHotspot {
    private static final String TAG = "livi";
    private static final String PREFIX = "DIRECT-";
    private static final int DONE = -1;
    private static final int TRIES = 5;
    private static final long CALL_WAIT_S = 10;
    private static final long GROUP_WAIT_MS = 10_000;
    private static final long POLL_MS = 250;

    static final String[] PERMISSIONS = Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU
            ? new String[] {Manifest.permission.NEARBY_WIFI_DEVICES}
            : new String[] {Manifest.permission.ACCESS_COARSE_LOCATION, Manifest.permission.ACCESS_FINE_LOCATION};

    private static WifiP2pManager manager;
    private static WifiP2pManager.Channel channel;
    private static volatile String[] granted;
    private static Handler local;
    private static Object softAp;
    private static WifiManager.LocalOnlyHotspotReservation reservation;
    private static volatile int apFrequency;
    private static boolean localRefused;

    private LiviHotspot() {}

    private static native void stopped();

    static synchronized String[] start(Activity activity, String name, String passphrase, int frequency) {
        if (granted != null) {
            return granted;
        }
        try {
            if (!LiviActivity.awaited(() -> permitted(activity))) {
                Log.w(TAG, "[ap] no permission for nearby Wi-Fi devices");
                return null;
            }
            WifiManager wifi = activity.getSystemService(WifiManager.class);
            int shared = wifi.getConnectionInfo().getFrequency();
            if (shared >= 5000 && shared < 5900 && shared != frequency) {
                Log.i(TAG, "[ap] the connected Wi-Fi is at " + shared + " MHz, trying that first");
                granted = open(activity, wifi, name, passphrase, shared, false);
            }
            if (granted == null) {
                granted = open(activity, wifi, name, passphrase, frequency, true);
            }
            return granted;
        } catch (Exception e) {
            Log.w(TAG, "[ap] " + e);
            return null;
        }
    }

    private static String[] open(
            Activity activity, WifiManager wifi, String name, String passphrase, int frequency, boolean anyInBand)
            throws Exception {
        if (!localRefused && Build.VERSION.SDK_INT >= 36 && frequency >= 5000) {
            String[] up = local(wifi, name, passphrase, frequency);
            if (up != null) {
                return up;
            }
            localRefused = anyInBand;
        }
        if (!enabled(activity, wifi)) {
            Log.w(TAG, "[ap] Wi-Fi stayed off");
            return null;
        }
        if (manager == null) {
            manager = activity.getSystemService(WifiP2pManager.class);
            if (manager == null) {
                Log.w(TAG, "[ap] this device has no Wi-Fi Direct");
                return null;
            }
            HandlerThread thread = new HandlerThread("livi-p2p");
            thread.start();
            channel = manager.initialize(activity, thread.getLooper(), LiviHotspot::gone);
            watch(activity);
        }
        if (!p2pReady()) {
            Log.w(TAG, "[ap] Wi-Fi Direct stayed off");
            return null;
        }
        call(done -> manager.removeGroup(channel, done));
        String network = PREFIX + name;
        int refused = create(new WifiP2pConfig.Builder()
                .setNetworkName(network)
                .setPassphrase(passphrase)
                .setGroupOperatingFrequency(frequency)
                .build());
        if (refused != DONE && anyInBand) {
            Log.w(TAG, "[ap] " + network + " at " + frequency + " MHz refused with reason " + refused
                    + ", trying the band");
            refused = create(new WifiP2pConfig.Builder()
                    .setNetworkName(network)
                    .setPassphrase(passphrase)
                    .setGroupOperatingBand(frequency >= 5000
                            ? WifiP2pConfig.GROUP_OWNER_BAND_5GHZ
                            : WifiP2pConfig.GROUP_OWNER_BAND_2GHZ)
                    .build());
        }
        if (refused != DONE) {
            Log.w(TAG, "[ap] " + network + " at " + frequency + " MHz refused with reason " + refused);
            return null;
        }
        WifiP2pGroup group = formed();
        if (group == null) {
            Log.w(TAG, "[ap] " + network + " at " + frequency + " MHz did not come up");
            return null;
        }
        String iface = group.getInterface();
        if (!addressed(iface)) {
            Log.w(TAG, "[ap] " + group.getNetworkName() + " is up, but " + iface + " has no address");
            return null;
        }
        Log.i(TAG, "[ap] " + group.getNetworkName() + " is up on " + iface + " at "
                + group.getFrequency() + " MHz");
        return new String[] {
            iface, group.getNetworkName(), group.getPassphrase(), Integer.toString(group.getFrequency())
        };
    }

    static synchronized void stop() {
        String[] was = granted;
        if (was == null) {
            return;
        }
        granted = null;
        WifiManager.LocalOnlyHotspotReservation hotspot = reservation;
        reservation = null;
        try {
            if (hotspot != null) {
                hotspot.close();
            } else {
                call(done -> manager.removeGroup(channel, done));
            }
            Log.i(TAG, "[ap] " + was[1] + " closed");
        } catch (Exception e) {
            Log.w(TAG, "[ap] " + e);
        }
        stopped();
    }

    private static String[] local(WifiManager wifi, String name, String passphrase, int frequency) throws Exception {
        if (local == null) {
            HandlerThread thread = new HandlerThread("livi-ap");
            thread.start();
            local = new Handler(thread.getLooper());
        }
        if (softAp == null) {
            softAp = watchSoftAp(wifi);
        }
        apFrequency = 0;
        Set<String> before = ipv4();
        SparseIntArray channels = new SparseIntArray();
        channels.put(SoftApConfiguration.BAND_5GHZ, (frequency - 5000) / 5);
        SoftApConfiguration wanted = new SoftApConfiguration.Builder()
                .setWifiSsid(WifiSsid.fromBytes(name.getBytes(StandardCharsets.UTF_8)))
                .setPassphrase(passphrase, SoftApConfiguration.SECURITY_TYPE_WPA2_PSK)
                .setChannels(channels)
                .build();
        Object reserved = reserve(callback -> wifi.startLocalOnlyHotspotWithConfiguration(wanted, local::post, callback));
        if (!(reserved instanceof WifiManager.LocalOnlyHotspotReservation)) {
            Log.w(TAG, "[ap] local hotspot at " + frequency + " MHz refused with reason " + reserved
                    + ", trying Wi-Fi Direct");
            return null;
        }
        WifiManager.LocalOnlyHotspotReservation hotspot = (WifiManager.LocalOnlyHotspotReservation) reserved;
        reservation = hotspot;
        String iface = null;
        long deadline = System.currentTimeMillis() + GROUP_WAIT_MS;
        while ((apFrequency <= 0 || iface == null) && System.currentTimeMillis() < deadline) {
            Thread.sleep(POLL_MS);
            iface = added(before);
        }
        int frequencyOnAir = apFrequency;
        if (iface == null || frequencyOnAir < 5000) {
            Log.w(TAG, "[ap] local hotspot is up on " + iface + " at " + frequencyOnAir + " MHz, trying Wi-Fi Direct");
            reservation = null;
            hotspot.close();
            return null;
        }
        SoftApConfiguration config = hotspot.getSoftApConfiguration();
        WifiSsid ssid = config.getWifiSsid();
        String network = ssid == null ? name : new String(ssid.getBytes(), StandardCharsets.UTF_8);
        Log.i(TAG, "[ap] " + network + " is up on " + iface + " at " + frequencyOnAir + " MHz");
        return new String[] {iface, network, config.getPassphrase(), Integer.toString(frequencyOnAir)};
    }

    private static Object reserve(Consumer<WifiManager.LocalOnlyHotspotCallback> start) throws Exception {
        CompletableFuture<Object> result = new CompletableFuture<>();
        start.accept(new WifiManager.LocalOnlyHotspotCallback() {
            private WifiManager.LocalOnlyHotspotReservation mine;

            @Override
            public void onStarted(WifiManager.LocalOnlyHotspotReservation hotspot) {
                mine = hotspot;
                if (!result.complete(hotspot)) {
                    hotspot.close();
                }
            }

            @Override
            public void onStopped() {
                if (mine != null && mine == reservation) {
                    reservation = null;
                    gone();
                }
            }

            @Override
            public void onFailed(int reason) {
                result.complete(reason);
            }
        });
        try {
            return result.get(CALL_WAIT_S, TimeUnit.SECONDS);
        } catch (TimeoutException e) {
            result.complete(null);
            return "no answer";
        }
    }

    private static Object watchSoftAp(WifiManager wifi) {
        try {
            Class<?> type = Class.forName("android.net.wifi.WifiManager$SoftApCallback");
            Object callback = Proxy.newProxyInstance(type.getClassLoader(), new Class<?>[] {type}, (self, method, args) -> {
                switch (method.getName()) {
                    case "equals":
                        return self == args[0];
                    case "hashCode":
                        return System.identityHashCode(self);
                    case "toString":
                        return "livi-ap";
                    case "onInfoChanged":
                        try {
                            Object info = args[0];
                            if (info instanceof List) {
                                List<?> infos = (List<?>) info;
                                info = infos.isEmpty() ? null : infos.get(0);
                            }
                            if (info != null) {
                                apFrequency = (int) info.getClass().getMethod("getFrequency").invoke(info);
                            }
                        } catch (ReflectiveOperationException | RuntimeException e) {
                            Log.w(TAG, "[ap] no frequency from Android: " + e);
                        }
                        return null;
                    default:
                        return null;
                }
            });
            Method register = WifiManager.class.getMethod(
                    "registerLocalOnlyHotspotSoftApCallback", Executor.class, type);
            register.invoke(wifi, (Executor) local::post, callback);
            return callback;
        } catch (ReflectiveOperationException | RuntimeException e) {
            Log.w(TAG, "[ap] no access point details from Android: " + e);
            return null;
        }
    }

    private static Set<String> ipv4() throws SocketException {
        Set<String> found = new HashSet<>();
        for (NetworkInterface net : Collections.list(NetworkInterface.getNetworkInterfaces())) {
            for (InetAddress address : Collections.list(net.getInetAddresses())) {
                if (address instanceof Inet4Address && !address.isLoopbackAddress()) {
                    found.add(net.getName() + "/" + address.getHostAddress());
                }
            }
        }
        return found;
    }

    private static String added(Set<String> before) throws SocketException {
        for (String entry : ipv4()) {
            if (!before.contains(entry)) {
                return entry.substring(0, entry.indexOf('/'));
            }
        }
        return null;
    }

    private static void gone() {
        String[] was = granted;
        if (was == null) {
            return;
        }
        granted = null;
        Log.w(TAG, "[ap] " + was[1] + " stopped");
        stopped();
    }

    private static void watch(Activity activity) {
        BroadcastReceiver receiver = new BroadcastReceiver() {
            @Override
            public void onReceive(Context context, Intent intent) {
                WifiP2pInfo info = Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU
                        ? intent.getParcelableExtra(WifiP2pManager.EXTRA_WIFI_P2P_INFO, WifiP2pInfo.class)
                        : intent.getParcelableExtra(WifiP2pManager.EXTRA_WIFI_P2P_INFO);
                if (info != null && !info.groupFormed) {
                    manager.requestGroupInfo(channel, group -> {
                        if (group == null) {
                            gone();
                        }
                    });
                }
            }
        };
        IntentFilter filter = new IntentFilter(WifiP2pManager.WIFI_P2P_CONNECTION_CHANGED_ACTION);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            activity.registerReceiver(receiver, filter, Context.RECEIVER_NOT_EXPORTED);
        } else {
            activity.registerReceiver(receiver, filter);
        }
    }

    private static boolean p2pReady() throws Exception {
        long deadline = System.currentTimeMillis() + GROUP_WAIT_MS;
        while (System.currentTimeMillis() < deadline) {
            CompletableFuture<Integer> state = new CompletableFuture<>();
            manager.requestP2pState(channel, state::complete);
            if (state.get(CALL_WAIT_S, TimeUnit.SECONDS) == WifiP2pManager.WIFI_P2P_STATE_ENABLED) {
                return true;
            }
            Thread.sleep(POLL_MS);
        }
        return false;
    }

    private static int create(WifiP2pConfig config) throws Exception {
        int refused = DONE;
        for (int i = 0; i < TRIES; i++) {
            refused = call(done -> manager.createGroup(channel, config, done));
            if (refused != WifiP2pManager.BUSY) {
                return refused;
            }
            Thread.sleep(GROUP_WAIT_MS / TRIES);
        }
        return refused;
    }

    private static int call(Consumer<WifiP2pManager.ActionListener> action) throws Exception {
        CompletableFuture<Integer> result = new CompletableFuture<>();
        action.accept(new WifiP2pManager.ActionListener() {
            @Override
            public void onSuccess() {
                result.complete(DONE);
            }

            @Override
            public void onFailure(int reason) {
                result.complete(reason);
            }
        });
        return result.get(CALL_WAIT_S, TimeUnit.SECONDS);
    }

    private static WifiP2pGroup formed() throws Exception {
        long deadline = System.currentTimeMillis() + GROUP_WAIT_MS;
        while (System.currentTimeMillis() < deadline) {
            CompletableFuture<WifiP2pGroup> info = new CompletableFuture<>();
            manager.requestGroupInfo(channel, info::complete);
            WifiP2pGroup group = info.get(CALL_WAIT_S, TimeUnit.SECONDS);
            if (group != null && group.isGroupOwner() && group.getInterface() != null && group.getFrequency() > 0) {
                return group;
            }
            Thread.sleep(POLL_MS);
        }
        return null;
    }

    private static boolean addressed(String iface) throws InterruptedException {
        long deadline = System.currentTimeMillis() + GROUP_WAIT_MS;
        while (System.currentTimeMillis() < deadline) {
            try {
                NetworkInterface net = NetworkInterface.getByName(iface);
                if (net != null && net.getInetAddresses().hasMoreElements()) {
                    return true;
                }
            } catch (SocketException e) {
                Log.w(TAG, "[ap] " + e);
            }
            Thread.sleep(POLL_MS);
        }
        return false;
    }

    private static boolean enabled(Activity activity, WifiManager wifi) throws InterruptedException {
        if (wifi.isWifiEnabled()) {
            return true;
        }
        activity.runOnUiThread(() -> activity.startActivity(new Intent(Settings.Panel.ACTION_WIFI)));
        return LiviActivity.awaited(wifi::isWifiEnabled);
    }

    private static boolean permitted(Activity activity) {
        for (String permission : PERMISSIONS) {
            if (activity.checkSelfPermission(permission) != PackageManager.PERMISSION_GRANTED) {
                return false;
            }
        }
        return true;
    }
}
