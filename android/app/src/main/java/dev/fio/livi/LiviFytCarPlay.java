// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

package dev.fio.livi;

import android.util.Log;
import java.io.File;
import java.io.IOException;
import java.util.Locale;

/**
 * Wireless CarPlay's iAP2 channel over the external Bluetooth module of FYT head units.
 *
 * <p>{@code blink} relays the module's serial-port profile to {@code /dev/rf_serial} as CRLF
 * lines, captured from the stock {@code CarplayService}:
 *
 * <ul>
 *   <li>{@code JH<12 hex>}: a phone's link is up. {@code US}, {@code UU<32 hex>}..., {@code UE}:
 *       the service UUIDs it offers.
 *   <li>{@code AT#SP<12 hex><32 hex>}: open an RFCOMM channel to that phone's service. {@code SV}
 *       answers once it is open.
 *   <li>{@code AT#SG<hex>} sends bytes over it, {@code SI<hex>} brings bytes from the phone.
 *   <li>{@code AT#SH} closes it, {@code SS} reports it closed.
 * </ul>
 *
 * <p>The bytes are the plain iAP2 link stream, the same the native side reads from an RFCOMM socket
 * on Android's adapter, so an open channel is handed over as one. Authentication stays with the
 * native side's MFi coprocessor; the module only carries bytes. The stock {@code CarplayService}
 * holds the port, so it is stopped first, which needs root.
 */
final class LiviFytCarPlay {
    static final String PORT = "/dev/rf_serial";
    static final String IAP2 = "00000000DECAFADEDECADEAFDECACAFE";
    private static final String TAG = "livi";
    private static final String SERVICE = "CarplayServer";
    private static final String DAEMON = "CarplayService";
    private static final int BYTES_PER_LINE = 100;
    // The module answers an open with SV or SS; without either, ask again after this.
    private static final long OPEN_TIMEOUT_MS = 10_000;
    // The stock client asks for the module's version, name and address once the port is open.
    private static final String HELLO = "AT#VE\r\nAT#QN\r\nAT#QI\r\n";

    private static final String GUARD = String.join("\n",
            "setprop ctl.stop " + SERVICE,
            "for i in 1 2 3 4 5 6 7 8 9 10; do pidof " + DAEMON + " >/dev/null 2>&1 || break; sleep 0.3; done",
            "if pidof " + DAEMON + " >/dev/null 2>&1; then " + LiviFytPort.err(DAEMON + " still runs") + "; exit 8; fi");

    private static volatile boolean serving;
    private static volatile LiviFytPort port;
    private static volatile LiviFytLink session;
    private static volatile LiviFytLink.Phones phones;
    private static volatile String peer;
    private static volatile boolean offersIap2;
    private static volatile long openingSince;

    private LiviFytCarPlay() {}

    static boolean present() {
        return new File(PORT).exists();
    }

    /** Starts serving CarPlay phones on the module. False when this unit has no such port. */
    static synchronized boolean listen(LiviFytLink.Phones handoff) {
        if (serving) {
            return true;
        }
        if (!present()) {
            return false;
        }
        phones = handoff;
        LiviFytPort opened = new LiviFytPort(PORT, GUARD, true, new LiviFytPort.Lines() {
            @Override
            public void opened() {
                send(HELLO);
            }

            @Override
            public void line(String line) {
                route(line);
            }

            @Override
            public void closed() {
                openingSince = 0;
                LiviFytLink open = session;
                if (open != null) {
                    open.end();
                }
            }
        });
        port = opened;
        opened.start("fyt-cp");
        serving = true;
        Log.i(TAG, "[fyt] CarPlay waits for phones on the FYT module, " + SERVICE + " is stopped");
        return true;
    }

    static boolean serving() {
        return serving;
    }

    /** Opens the iAP2 channel to [mac], as the native reconnect loop asks. Null when asked. */
    static String page(String mac) {
        String wanted = mac.toUpperCase(Locale.ROOT);
        if (session != null) {
            return null;
        }
        if (!wanted.equalsIgnoreCase(peer)) {
            return "the FYT module has no link to " + wanted;
        }
        connect(wanted);
        return null;
    }

    static boolean drop(String mac) {
        LiviFytLink open = session;
        if (open == null || !open.peer.equalsIgnoreCase(mac)) {
            return false;
        }
        open.end();
        return true;
    }

    static void route(String line) {
        if (line.startsWith("JH") && LiviFytPort.address(line.substring(2)) != null) {
            peer = LiviFytPort.address(line.substring(2));
            Log.i(TAG, "[fyt] " + peer + " is linked to the module");
        } else if (line.equals("US")) {
            offersIap2 = false;
        } else if (line.startsWith("UU")) {
            offersIap2 |= line.substring(2).equals(IAP2);
        } else if (line.equals("UE")) {
            String linked = peer;
            if (offersIap2 && linked != null && session == null) {
                Log.i(TAG, "[fyt] " + linked + " offers iAP2, opening it");
                connect(linked);
            }
        } else if (line.equals("SV")) {
            open();
        } else if (line.startsWith("SI")) {
            byte[] bytes = LiviFytPort.hex(line.substring(2));
            LiviFytLink open = session;
            if (bytes != null && open != null) {
                open.deliver(bytes);
            }
        } else if (line.equals("SS")) {
            openingSince = 0;
            LiviFytLink open = session;
            if (open != null) {
                Log.i(TAG, "[fyt] " + open.peer + " closed iAP2");
                open.end();
            }
        } else {
            Log.d(TAG, "[fyt] cp " + line);
        }
    }

    private static void connect(String mac) {
        long now = System.currentTimeMillis();
        if (now - openingSince < OPEN_TIMEOUT_MS) {
            return;
        }
        openingSince = now;
        send(connectLine(mac));
    }

    static String connectLine(String mac) {
        return "AT#SP" + mac.replace(":", "").toUpperCase(Locale.ROOT) + IAP2 + "\r\n";
    }

    private static void open() {
        openingSince = 0;
        String linked = peer;
        LiviFytLink.Phones handoff = phones;
        if (linked == null || handoff == null || session != null) {
            return;
        }
        try {
            LiviFytLink link = LiviFytLink.open(linked, handoff, LiviFytCarPlay::sendBytes, ended -> {
                if (session == ended) {
                    session = null;
                    send("AT#SH\r\n");
                }
            });
            if (!link.done()) {
                session = link;
            }
            Log.i(TAG, "[fyt] iAP2 open to " + linked + " on the module");
        } catch (IOException e) {
            Log.w(TAG, "[fyt] " + e);
            send("AT#SH\r\n");
        }
    }

    private static void sendBytes(byte[] bytes, int offset, int length) {
        send(lines(bytes, offset, length));
    }

    static String lines(byte[] bytes, int offset, int length) {
        return LiviFytPort.encode("AT#SG", bytes, offset, length, BYTES_PER_LINE);
    }

    private static void send(String text) {
        LiviFytPort open = port;
        if (open != null) {
            open.send(text);
        }
    }
}
