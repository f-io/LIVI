// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

package dev.fio.livi;

import android.content.Context;
import android.content.pm.ApplicationInfo;
import android.content.pm.PackageManager;
import android.util.Log;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.IOException;

/**
 * Android Auto over the external Bluetooth module of FYT head units.
 *
 * <p>On FYT UIS7862 units running DUDUOS, phones pair with an external module ("DUDUAUTO"), not
 * with Android's adapter. The vendor's {@code blink} daemon owns the module's Android Auto RFCOMM
 * service and relays it to the pseudo-terminal {@code /dev/auto_serial} as CRLF lines:
 *
 * <ul>
 *   <li>{@code JH<12 hex>}: the phone's hands-free link is up, with its address.
 *   <li>{@code AA}: the phone opened the Android Auto channel. The head unit speaks first.
 *   <li>{@code SS}: the phone closed the channel.
 *   <li>{@code ZB<hex>}: bytes from the phone. To the phone: {@code AT#ZA<hex>}.
 * </ul>
 *
 * <p>Each opened channel becomes one socket handed to the native side, which runs the same
 * bootstrap as for a phone on Android's adapter. The stock {@code com.syu.carlink} reads the same
 * terminal, so it must be disabled first: two readers split the phone's lines between them.
 */
final class LiviFyt {
    static final String PORT = "/dev/auto_serial";
    private static final String TAG = "livi";
    private static final String STOCK = "com.syu.carlink";
    private static final String NO_PEER = "00:00:00:00:00:00";
    private static final int BYTES_PER_LINE = 50;
    private static final int HEADER = 4;
    private static final int START_REQUEST = 1;
    private static final int START_RESPONSE = 7;
    private static final int PING_REQUEST = 8;
    private static final int PING_RESPONSE = 9;
    private static final byte[] ALREADY_STARTED = LiviFytPort.hex("18FCFFFFFFFFFFFFFFFF01");
    private static final byte[] PING_TRAILER = {0x12, 0x00};

    // Root can open the node where the app cannot, so it checks the stock client for itself.
    private static final String GUARD = String.join("\n",
            "if [ \"$(pm list packages -d " + STOCK + " 2>/dev/null)\" != \"package:" + STOCK + "\" ]"
                    + " && pm list packages " + STOCK + " 2>/dev/null | grep -qx \"package:" + STOCK + "\"; then",
            "  " + LiviFytPort.err(STOCK + " is enabled") + "; exit 7",
            "fi",
            "if pidof " + STOCK + " >/dev/null 2>&1; then " + LiviFytPort.err(STOCK + " is running") + "; exit 8; fi");

    private static volatile boolean serving;
    private static volatile LiviFytPort port;
    private static volatile LiviFytLink session;
    private static volatile String peer = NO_PEER;
    private static final ByteArrayOutputStream IDLE = new ByteArrayOutputStream();

    private LiviFyt() {}

    /** Whether this unit relays its Bluetooth module to {@link #PORT}. */
    static boolean present() {
        return new File(PORT).exists();
    }

    /**
     * Starts serving the module's Android Auto channel. False when there is no module or the stock
     * client still owns it; the reason is logged.
     */
    static synchronized boolean listen(Context context, LiviFytLink.Phones phones) {
        if (serving) {
            return true;
        }
        if (!present()) {
            return false;
        }
        if (stockEnabled(context.getPackageManager())) {
            Log.w(TAG, "[fyt] " + STOCK + " owns " + PORT + ", disable it to use the FYT module");
            return false;
        }
        LiviFytPort opened = new LiviFytPort(PORT, GUARD, false, new LiviFytPort.Lines() {
            @Override
            public void opened() {}

            @Override
            public void line(String line) {
                route(line, phones);
            }

            @Override
            public void closed() {
                LiviFytLink open = session;
                if (open != null) {
                    open.end();
                }
            }
        });
        port = opened;
        opened.start("fyt-aa");
        serving = true;
        Log.i(TAG, "[fyt] Android Auto waits for phones on the FYT module");
        return true;
    }

    static boolean serving() {
        return serving;
    }

    /** Ends the open session with [peer]. The module keeps its own link to the phone. */
    static boolean drop(String peer) {
        LiviFytLink open = session;
        if (open == null || !open.peer.equalsIgnoreCase(peer)) {
            return false;
        }
        open.end();
        return true;
    }

    private static boolean stockEnabled(PackageManager packages) {
        try {
            ApplicationInfo info = packages.getApplicationInfo(STOCK, 0);
            return info.enabled;
        } catch (PackageManager.NameNotFoundException e) {
            return false;
        }
    }

    private static void route(String line, LiviFytLink.Phones phones) {
        if (line.equals("AA")) {
            open(phones);
        } else if (line.equals("SS")) {
            Log.i(TAG, "[fyt] the phone closed Android Auto");
            LiviFytLink open = session;
            if (open != null) {
                open.end();
            }
        } else if (line.startsWith("JH") && LiviFytPort.address(line.substring(2)) != null) {
            peer = LiviFytPort.address(line.substring(2));
            Log.i(TAG, "[fyt] hands-free link up to " + peer);
        } else if (line.startsWith("ZB")) {
            byte[] bytes = LiviFytPort.hex(line.substring(2));
            if (bytes != null && bytes.length > 0) {
                fromPhone(bytes);
            }
        } else {
            Log.d(TAG, "[fyt] " + line);
        }
    }

    private static void open(LiviFytLink.Phones phones) {
        LiviFytLink old = session;
        if (old != null) {
            old.end();
        }
        synchronized (IDLE) {
            IDLE.reset();
        }
        try {
            LiviFytLink link = LiviFytLink.open(peer, phones, LiviFyt::send, ended -> {
                if (session == ended) {
                    session = null;
                }
            });
            if (!link.done()) {
                session = link;
            }
            Log.i(TAG, "[fyt] " + link.peer + " opened Android Auto on the module");
        } catch (IOException e) {
            Log.w(TAG, "[fyt] " + e);
        }
    }

    private static void fromPhone(byte[] bytes) {
        LiviFytLink open = session;
        if (open != null && open.deliver(bytes)) {
            return;
        }
        // After the WiFi session is up the phone keeps talking here. The stock client answers
        // pings and repeated start requests, and the phone drops the module link if nobody does.
        synchronized (IDLE) {
            IDLE.write(bytes, 0, bytes.length);
            byte[] buffered = IDLE.toByteArray();
            int at = 0;
            while (buffered.length - at >= HEADER) {
                int size = ((buffered[at] & 0xFF) << 8) | (buffered[at + 1] & 0xFF);
                int end = at + HEADER + size;
                if (end > buffered.length) {
                    break;
                }
                int type = ((buffered[at + 2] & 0xFF) << 8) | (buffered[at + 3] & 0xFF);
                byte[] payload = new byte[size];
                System.arraycopy(buffered, at + HEADER, payload, 0, size);
                byte[] reply = idleReply(type, payload);
                if (reply != null) {
                    send(reply, 0, reply.length);
                }
                at = end;
            }
            IDLE.reset();
            IDLE.write(buffered, at, buffered.length - at);
        }
    }

    static byte[] idleReply(int type, byte[] payload) {
        if (type == PING_REQUEST) {
            byte[] body = new byte[payload.length + PING_TRAILER.length];
            System.arraycopy(payload, 0, body, 0, payload.length);
            System.arraycopy(PING_TRAILER, 0, body, payload.length, PING_TRAILER.length);
            return frame(PING_RESPONSE, body);
        }
        if (type == START_REQUEST && payload.length == 0) {
            return frame(START_RESPONSE, ALREADY_STARTED);
        }
        return null;
    }

    private static byte[] frame(int type, byte[] body) {
        byte[] out = new byte[HEADER + body.length];
        out[0] = (byte) (body.length >> 8);
        out[1] = (byte) body.length;
        out[2] = (byte) (type >> 8);
        out[3] = (byte) type;
        System.arraycopy(body, 0, out, HEADER, body.length);
        return out;
    }

    /** Sends bytes to the phone as {@code AT#ZA} lines of at most 50 bytes, as the stock client does. */
    private static void send(byte[] bytes, int offset, int length) {
        LiviFytPort open = port;
        if (open != null) {
            open.send(lines(bytes, offset, length));
        }
    }

    static String lines(byte[] bytes, int offset, int length) {
        return LiviFytPort.encode("AT#ZA", bytes, offset, length, BYTES_PER_LINE);
    }
}
