// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

package dev.fio.livi;

import android.Manifest;
import android.annotation.SuppressLint;
import android.content.Context;
import android.content.pm.PackageManager;
import android.location.Location;
import android.location.LocationListener;
import android.location.LocationManager;
import android.os.Bundle;
import android.os.Looper;
import android.util.Log;
import java.io.IOException;
import java.util.Locale;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.atomic.AtomicReference;

/**
 * Hands the head unit's own GNSS fixes to the core as telemetry {@code gps}, from where they reach
 * Android Auto's location sensor and CarPlay's location information.
 *
 * <p>Head units such as FYT's keep their receiver behind the vendor's GNSS HAL with no NMEA port,
 * so Android's location service is the only way in. Only the GPS provider is used: a network fix
 * would tell the phone a worse position than its own.
 */
final class LiviLocation {
    static final String[] PERMISSIONS = {
        Manifest.permission.ACCESS_FINE_LOCATION, Manifest.permission.ACCESS_COARSE_LOCATION
    };
    private static final String TAG = "livi";
    private static final long INTERVAL_MS = 1_000;
    private static final ExecutorService PUSHING = Executors.newSingleThreadExecutor(run -> {
        Thread thread = new Thread(run, "location");
        thread.setDaemon(true);
        return thread;
    });
    // Only the newest fix is worth sending; older ones waiting behind a slow push are dropped.
    private static final AtomicReference<String> PENDING = new AtomicReference<>();
    private static LocationManager manager;
    private static LocationListener listener;
    private static boolean warned;

    private LiviLocation() {}

    /** Starts following the receiver. Safe to call again, e.g. once permission was granted. */
    @SuppressLint("MissingPermission")
    static synchronized void start(Context context) {
        if (listener != null) {
            return;
        }
        if (context.checkSelfPermission(Manifest.permission.ACCESS_FINE_LOCATION)
                != PackageManager.PERMISSION_GRANTED) {
            Log.i(TAG, "[location] waiting for the location permission");
            return;
        }
        LocationManager locations = context.getSystemService(LocationManager.class);
        if (locations == null || !locations.getAllProviders().contains(LocationManager.GPS_PROVIDER)) {
            Log.i(TAG, "[location] this unit has no GPS receiver");
            return;
        }
        LocationListener following = new LocationListener() {
            @Override
            public void onLocationChanged(Location fix) {
                offer(fix);
            }

            @Override
            @SuppressWarnings("deprecation") // still abstract below API 30
            public void onStatusChanged(String provider, int status, Bundle extras) {}

            @Override
            public void onProviderEnabled(String provider) {}

            @Override
            public void onProviderDisabled(String provider) {}
        };
        locations.requestLocationUpdates(
                LocationManager.GPS_PROVIDER, INTERVAL_MS, 0f, following, Looper.getMainLooper());
        manager = locations;
        listener = following;
        Log.i(TAG, "[location] the unit's GPS feeds LIVI");
    }

    static synchronized void stop() {
        if (manager != null && listener != null) {
            manager.removeUpdates(listener);
        }
        manager = null;
        listener = null;
    }

    private static void offer(Location fix) {
        String patch = patch(
                fix.getLatitude(),
                fix.getLongitude(),
                fix.hasAltitude() ? fix.getAltitude() : null,
                fix.hasSpeed() ? (double) fix.getSpeed() : null,
                fix.hasBearing() ? (double) fix.getBearing() : null,
                fix.hasAccuracy() ? (double) fix.getAccuracy() : null,
                fix.getTime());
        if (PENDING.getAndSet(patch) == null) {
            PUSHING.execute(LiviLocation::push);
        }
    }

    private static void push() {
        String patch = PENDING.getAndSet(null);
        if (patch == null) {
            return;
        }
        try {
            if (LiviTelemetry.post(patch)) {
                warned = false;
                return;
            }
        } catch (IOException e) {
            // The core's telemetry is not listening yet; the next fix tries again.
        }
        if (!warned) {
            warned = true;
            Log.w(TAG, "[location] LIVI's telemetry did not take the fix");
        }
    }

    /** One fix as a telemetry patch. Absent values stay out so they do not overwrite others. */
    static String patch(double lat, double lng, Double alt, Double speedMs, Double heading,
            Double accuracyM, long fixTs) {
        StringBuilder json = new StringBuilder("{\"gps\":{");
        json.append("\"lat\":").append(number(lat)).append(",\"lng\":").append(number(lng));
        field(json, "alt", alt);
        field(json, "speedMs", speedMs);
        field(json, "heading", heading);
        field(json, "accuracyM", accuracyM);
        json.append(",\"fixTs\":").append(fixTs).append("}}");
        return json.toString();
    }

    private static void field(StringBuilder json, String key, Double value) {
        if (value != null && !value.isNaN() && !value.isInfinite()) {
            json.append(",\"").append(key).append("\":").append(number(value));
        }
    }

    private static String number(double value) {
        return String.format(Locale.ROOT, "%.7f", value);
    }
}
