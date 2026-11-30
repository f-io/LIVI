// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

package dev.fio.livi;

import android.content.Context;
import android.content.pm.ApplicationInfo;
import android.content.pm.PackageManager;
import android.os.ParcelFileDescriptor;
import android.system.ErrnoException;
import android.system.Os;
import android.system.OsConstants;
import android.util.Log;
import java.io.BufferedReader;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileDescriptor;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.util.Locale;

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
    interface Phones {
        void opened(int fd, String peer);
    }

    static final String PORT = "/dev/auto_serial";
    private static final String TAG = "livi";
    private static final String STOCK = "com.syu.carlink";
    private static final String NO_PEER = "00:00:00:00:00:00";
    private static final String PID_TAG = "BLINKBRIDGE_PID ";
    private static final String ERR_TAG = "BLINKBRIDGE_ERR ";
    private static final int HEX_PER_LINE = 100;
    private static final int HEADER = 4;
    private static final int START_REQUEST = 1;
    private static final int START_RESPONSE = 7;
    private static final int PING_REQUEST = 8;
    private static final int PING_RESPONSE = 9;
    private static final int BUFFER = 4096;
    private static final long REOPEN_MS = 5_000;
    private static final byte[] ALREADY_STARTED = hex("18FCFFFFFFFFFFFFFFFF01");
    private static final byte[] PING_TRAILER = {0x12, 0x00};

    // Toybox's `stty raw` on FYT leaves IUCLC, ICRNL, IXON/IXOFF and OPOST on, which lowercases
    // and rewrites the daemon's lines, so every transformation is named.
    private static final String BRIDGE = String.join("\n",
            "P=$(readlink -f " + PORT + ")",
            "if [ ! -c \"$P\" ]; then echo \"" + ERR_TAG + "not a character device: $P\"; exit 3; fi",
            "OLD=$(stty -g < \"$P\") || { echo \"" + ERR_TAG + "cannot read the tty mode\"; exit 4; }",
            "R=",
            "cleanup() {",
            "  trap - EXIT HUP INT TERM",
            "  if [ -n \"$R\" ]; then kill \"$R\" 2>/dev/null; wait \"$R\" 2>/dev/null; fi",
            "  stty \"$OLD\" < \"$P\" 2>/dev/null",
            "}",
            "trap cleanup EXIT HUP INT TERM",
            "stty raw -echo -iuclc -icrnl -inlcr -igncr -ixon -ixoff -opost < \"$P\""
                    + " || { echo \"" + ERR_TAG + "stty failed\"; exit 5; }",
            "exec 3<>\"$P\" || { echo \"" + ERR_TAG + "cannot open $P\"; exit 6; }",
            "cat <&3 &",
            "R=$!",
            "echo \"" + PID_TAG + "$R\"",
            "cat >&3");

    // Root can open the node where the app cannot, so it checks the stock client for itself.
    private static final String GUARD = String.join("\n",
            "if [ \"$(pm list packages -d " + STOCK + " 2>/dev/null)\" != \"package:" + STOCK + "\" ]"
                    + " && pm list packages " + STOCK + " 2>/dev/null | grep -qx \"package:" + STOCK + "\"; then",
            "  echo \"" + ERR_TAG + STOCK + " is enabled\"; exit 7",
            "fi",
            "if pidof " + STOCK + " >/dev/null 2>&1; then echo \"" + ERR_TAG + STOCK + " is running\"; exit 8; fi");

    private static volatile boolean serving;
    private static volatile Process bridge;
    private static volatile OutputStream toPhone;
    private static volatile Session session;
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
    static synchronized boolean listen(Context context, Phones phones) {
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
        Thread running = new Thread(() -> run(phones), "fyt-bridge");
        running.setDaemon(true);
        running.start();
        serving = true;
        Log.i(TAG, "[fyt] Android Auto waits for phones on the FYT module");
        return true;
    }

    static boolean serving() {
        return serving;
    }

    /** Ends the open session with [peer]. The module keeps its own link to the phone. */
    static boolean drop(String peer) {
        Session open = session;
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

    private static void run(Phones phones) {
        boolean root = false;
        while (true) {
            boolean opened = serve(root ? new String[] {"su", "-c", GUARD + "\n" + BRIDGE}
                    : new String[] {"sh", "-c", BRIDGE}, phones);
            if (!opened && !root) {
                Log.i(TAG, "[fyt] " + PORT + " is not open to the app, trying root");
                root = true;
                continue;
            }
            try {
                Thread.sleep(REOPEN_MS);
            } catch (InterruptedException e) {
                return;
            }
        }
    }

    /** Runs one bridge until it ends. Returns whether it opened the port. */
    private static boolean serve(String[] command, Phones phones) {
        Process process;
        try {
            process = new ProcessBuilder(command).redirectErrorStream(true).start();
        } catch (IOException e) {
            Log.w(TAG, "[fyt] " + command[0] + ": " + e);
            return false;
        }
        bridge = process;
        toPhone = process.getOutputStream();
        boolean opened = false;
        try (BufferedReader lines = new BufferedReader(
                new InputStreamReader(process.getInputStream(), StandardCharsets.ISO_8859_1))) {
            String line;
            while ((line = lines.readLine()) != null) {
                if (line.startsWith(PID_TAG)) {
                    opened = true;
                    Log.i(TAG, "[fyt] " + PORT + " is open");
                } else if (line.startsWith(ERR_TAG)) {
                    Log.w(TAG, "[fyt] " + line.substring(ERR_TAG.length()));
                } else {
                    route(line, phones);
                }
            }
        } catch (IOException e) {
            Log.w(TAG, "[fyt] " + e);
        } finally {
            Session open = session;
            if (open != null) {
                open.end();
            }
            toPhone = null;
            bridge = null;
            process.destroy();
        }
        Log.i(TAG, "[fyt] the bridge ended");
        return opened;
    }

    private static void route(String raw, Phones phones) {
        // DUDUOS sets IUCLC on the terminal, so lines may arrive lowercased before stty runs.
        String line = raw.trim().toUpperCase(Locale.ROOT);
        if (line.equals("AA")) {
            open(phones);
        } else if (line.equals("SS")) {
            Log.i(TAG, "[fyt] the phone closed Android Auto");
            Session open = session;
            if (open != null) {
                open.end();
            }
        } else if (line.startsWith("JH") && address(line.substring(2)) != null) {
            peer = address(line.substring(2));
            Log.i(TAG, "[fyt] hands-free link up to " + peer);
        } else if (line.startsWith("ZB")) {
            byte[] bytes = hex(line.substring(2));
            if (bytes != null && bytes.length > 0) {
                fromPhone(bytes);
            }
        } else if (!line.isEmpty()) {
            Log.d(TAG, "[fyt] " + raw.trim());
        }
    }

    private static void open(Phones phones) {
        Session old = session;
        if (old != null) {
            old.end();
        }
        try {
            ParcelFileDescriptor[] pair = ParcelFileDescriptor.createSocketPair();
            Session opened = new Session(pair[0], peer);
            synchronized (IDLE) {
                IDLE.reset();
            }
            session = opened;
            opened.pump();
            Log.i(TAG, "[fyt] " + peer + " opened Android Auto on the module");
            phones.opened(pair[1].detachFd(), peer);
        } catch (IOException e) {
            Log.w(TAG, "[fyt] " + e);
        }
    }

    private static void fromPhone(byte[] bytes) {
        Session open = session;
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
        OutputStream out = toPhone;
        if (out == null) {
            return;
        }
        synchronized (LiviFyt.class) {
            try {
                out.write(lines(bytes, offset, length).getBytes(StandardCharsets.US_ASCII));
                out.flush();
            } catch (IOException e) {
                Log.w(TAG, "[fyt] cannot write to the module: " + e);
                Process process = bridge;
                if (process != null) {
                    process.destroy();
                }
            }
        }
    }

    static String lines(byte[] bytes, int offset, int length) {
        StringBuilder lines = new StringBuilder();
        for (int at = offset; at < offset + length; at += HEX_PER_LINE / 2) {
            lines.append("AT#ZA");
            for (int i = at; i < Math.min(at + HEX_PER_LINE / 2, offset + length); i++) {
                lines.append(String.format(Locale.ROOT, "%02X", bytes[i] & 0xFF));
            }
            lines.append("\r\n");
        }
        return lines.toString();
    }

    /** {@code AABBCCDDEEFF} as {@code AA:BB:CC:DD:EE:FF}, or null. */
    static String address(String hex) {
        if (hex.length() != 12 || hex(hex) == null) {
            return null;
        }
        return String.join(":", hex.toUpperCase(Locale.ROOT).split("(?<=\\G..)"));
    }

    static byte[] hex(String text) {
        if (text.length() % 2 != 0) {
            return null;
        }
        byte[] out = new byte[text.length() / 2];
        for (int i = 0; i < out.length; i++) {
            int high = Character.digit(text.charAt(i * 2), 16);
            int low = Character.digit(text.charAt(i * 2 + 1), 16);
            if (high < 0 || low < 0) {
                return null;
            }
            out[i] = (byte) ((high << 4) | low);
        }
        return out;
    }

    /** One opened Android Auto channel, bridged to the native side through a socket. */
    private static final class Session {
        final String peer;
        private final ParcelFileDescriptor ours;
        private final FileDescriptor fd;
        private final OutputStream toNative;
        private volatile boolean ended;

        Session(ParcelFileDescriptor ours, String peer) {
            this.ours = ours;
            this.peer = peer;
            this.fd = ours.getFileDescriptor();
            this.toNative = new FileOutputStream(fd);
        }

        void pump() {
            Thread pumping = new Thread(() -> {
                byte[] buffer = new byte[BUFFER];
                try (InputStream in = new FileInputStream(fd)) {
                    int n;
                    while ((n = in.read(buffer)) > 0) {
                        send(buffer, 0, n);
                    }
                } catch (IOException ignored) {
                } finally {
                    end();
                }
            }, "fyt-out");
            pumping.setDaemon(true);
            pumping.start();
        }

        boolean deliver(byte[] bytes) {
            if (ended) {
                return false;
            }
            try {
                toNative.write(bytes);
                toNative.flush();
                return true;
            } catch (IOException e) {
                end();
                return false;
            }
        }

        synchronized void end() {
            if (ended) {
                return;
            }
            ended = true;
            if (session == this) {
                session = null;
            }
            try {
                Os.shutdown(fd, OsConstants.SHUT_RDWR);
            } catch (ErrnoException ignored) {
            }
            try {
                ours.close();
            } catch (IOException ignored) {
            }
        }
    }
}
