// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

package dev.fio.livi;

import android.content.res.Configuration;
import android.util.Log;
import java.io.BufferedReader;
import java.io.IOException;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.net.InetSocketAddress;
import java.net.Socket;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.atomic.AtomicInteger;

/**
 * Follows the car's lights through Android's night mode.
 *
 * <p>In car mode, head units switch Android to night when the lights come on (FYT does so from the
 * illumination wire). That is pushed to LIVI's own telemetry as {@code nightMode}, which reaches
 * Android Auto and CarPlay as their night-mode signal. Outside car mode night mode is only a dark
 * theme, so it is left alone.
 */
final class LiviNight {
    private static final String TAG = "livi";
    private static final int PORT = 4000;
    private static final int TIMEOUT_MS = 2_000;
    private static final int ATTEMPTS = 30;
    private static final long RETRY_MS = 1_000;
    private static final ExecutorService PUSHING = Executors.newSingleThreadExecutor(run -> {
        Thread thread = new Thread(run, "night");
        thread.setDaemon(true);
        return thread;
    });
    private static final AtomicInteger LATEST = new AtomicInteger();
    private static Boolean told;

    private LiviNight() {}

    static synchronized void follow(Configuration config) {
        Boolean night = night(config.uiMode);
        if (night == null || night.equals(told)) {
            return;
        }
        told = night;
        int turn = LATEST.incrementAndGet();
        PUSHING.execute(() -> push(night, turn));
    }

    /** The car's night from a {@link Configuration#uiMode}, or null outside car mode. */
    static Boolean night(int uiMode) {
        if ((uiMode & Configuration.UI_MODE_TYPE_MASK) != Configuration.UI_MODE_TYPE_CAR) {
            return null;
        }
        return (uiMode & Configuration.UI_MODE_NIGHT_MASK) == Configuration.UI_MODE_NIGHT_YES;
    }

    /** Retries while the core is still starting; gives way when the lights changed again. */
    private static void push(boolean night, int turn) {
        for (int attempt = 0; attempt < ATTEMPTS && LATEST.get() == turn; attempt++) {
            try {
                if (post("{\"nightMode\":" + night + "}")) {
                    Log.i(TAG, "[night] the car's lights say " + (night ? "night" : "day"));
                    return;
                }
            } catch (IOException e) {
                // The core's telemetry is not listening yet.
            }
            try {
                Thread.sleep(RETRY_MS);
            } catch (InterruptedException e) {
                return;
            }
        }
        if (LATEST.get() == turn) {
            Log.w(TAG, "[night] LIVI's telemetry did not take the night mode");
        }
    }

    // A plain socket: cleartext HTTP through the platform client may be refused by policy.
    private static boolean post(String json) throws IOException {
        byte[] body = json.getBytes(StandardCharsets.UTF_8);
        try (Socket socket = new Socket()) {
            socket.connect(new InetSocketAddress("127.0.0.1", PORT), TIMEOUT_MS);
            socket.setSoTimeout(TIMEOUT_MS);
            OutputStream out = socket.getOutputStream();
            out.write(("POST /telemetry HTTP/1.1\r\nHost: 127.0.0.1\r\n"
                    + "Content-Type: application/json\r\nContent-Length: " + body.length
                    + "\r\nConnection: close\r\n\r\n").getBytes(StandardCharsets.US_ASCII));
            out.write(body);
            out.flush();
            String status = new BufferedReader(new InputStreamReader(
                    socket.getInputStream(), StandardCharsets.US_ASCII)).readLine();
            return status != null && status.matches("HTTP/1\\.[01] 2\\d\\d.*");
        }
    }
}
