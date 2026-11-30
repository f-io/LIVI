// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

package dev.fio.livi;

import android.os.ParcelFileDescriptor;
import android.system.ErrnoException;
import android.system.Os;
import android.system.OsConstants;
import java.io.FileDescriptor;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;

/** One channel the FYT module opened to a phone, bridged to the native side through a socket. */
final class LiviFytLink {
    interface Phones {
        void opened(int fd, String peer);
    }

    interface Sink {
        void send(byte[] bytes, int offset, int length);
    }

    interface Ended {
        void ended(LiviFytLink link);
    }

    private static final int BUFFER = 4096;

    final String peer;
    private final ParcelFileDescriptor ours;
    private final FileDescriptor fd;
    private final OutputStream toNative;
    private final Ended ended;
    private volatile boolean done;

    private LiviFytLink(ParcelFileDescriptor ours, String peer, Ended ended) {
        this.ours = ours;
        this.peer = peer;
        this.ended = ended;
        this.fd = ours.getFileDescriptor();
        this.toNative = new FileOutputStream(fd);
    }

    /**
     * Opens a link to [peer]: what the native side writes goes to [toPhone], [ended] runs once
     * when either side closes.
     */
    static LiviFytLink open(String peer, Phones phones, Sink toPhone, Ended ended) throws IOException {
        ParcelFileDescriptor[] pair = ParcelFileDescriptor.createSocketPair();
        LiviFytLink link = new LiviFytLink(pair[0], peer, ended);
        link.pump(toPhone);
        phones.opened(pair[1].detachFd(), peer);
        return link;
    }

    private void pump(Sink toPhone) {
        Thread pumping = new Thread(() -> {
            byte[] buffer = new byte[BUFFER];
            try (InputStream in = new FileInputStream(fd)) {
                int n;
                while ((n = in.read(buffer)) > 0) {
                    toPhone.send(buffer, 0, n);
                }
            } catch (IOException ignored) {
            } finally {
                end();
            }
        }, "fyt-out");
        pumping.setDaemon(true);
        pumping.start();
    }

    /** Hands bytes from the phone to the native side. False once the link is gone. */
    boolean deliver(byte[] bytes) {
        if (done) {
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

    void end() {
        synchronized (this) {
            if (done) {
                return;
            }
            done = true;
        }
        try {
            Os.shutdown(fd, OsConstants.SHUT_RDWR);
        } catch (ErrnoException ignored) {
        }
        try {
            ours.close();
        } catch (IOException ignored) {
        }
        ended.ended(this);
    }

    boolean done() {
        return done;
    }
}
