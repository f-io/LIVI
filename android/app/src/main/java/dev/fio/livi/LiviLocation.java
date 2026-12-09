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
import java.time.Instant;

final class LiviLocation {
    static final String[] PERMISSIONS = {
        Manifest.permission.ACCESS_FINE_LOCATION, Manifest.permission.ACCESS_COARSE_LOCATION
    };
    private static final String TAG = "livi";
    private static final long INTERVAL_MS = 1_000;
    private static final LocationListener LISTENER = new LocationListener() {
        @Override
        public void onLocationChanged(Location fix) {
            LiviActivity.publish(patch(fix));
        }

        @Override
        public void onStatusChanged(String provider, int status, Bundle extras) {}

        @Override
        public void onProviderEnabled(String provider) {}

        @Override
        public void onProviderDisabled(String provider) {}
    };
    private static LocationManager manager;

    private LiviLocation() {}

    @SuppressLint("MissingPermission")
    static void start(Context context) {
        if (manager != null
                || context.checkSelfPermission(Manifest.permission.ACCESS_FINE_LOCATION)
                        != PackageManager.PERMISSION_GRANTED) {
            return;
        }
        LocationManager locations = context.getSystemService(LocationManager.class);
        if (locations == null || !locations.getAllProviders().contains(LocationManager.GPS_PROVIDER)) {
            Log.i(TAG, "[location] no gps receiver");
            return;
        }
        locations.requestLocationUpdates(
                LocationManager.GPS_PROVIDER, INTERVAL_MS, 0f, LISTENER, Looper.getMainLooper());
        manager = locations;
        Log.i(TAG, "[location] following the unit's gps");
    }

    static void stop() {
        if (manager != null) {
            manager.removeUpdates(LISTENER);
            manager = null;
        }
    }

    private static String patch(Location fix) {
        StringBuilder json = new StringBuilder("{");
        json.append("\"Vehicle.CurrentLocation.Latitude\":").append(fix.getLatitude());
        field(json, "Longitude", fix.getLongitude());
        if (fix.hasAltitude()) {
            field(json, "Altitude", fix.getAltitude());
        }
        if (fix.hasSpeed()) {
            field(json, "Speed", fix.getSpeed());
        }
        if (fix.hasBearing()) {
            field(json, "Heading", fix.getBearing());
        }
        if (fix.hasAccuracy()) {
            field(json, "HorizontalAccuracy", fix.getAccuracy());
        }
        json.append(",\"Vehicle.CurrentLocation.Timestamp\":\"")
                .append(Instant.ofEpochMilli(fix.getTime()))
                .append("\"");
        return json.append("}").toString();
    }

    private static void field(StringBuilder json, String key, double value) {
        if (Double.isFinite(value)) {
            json.append(",\"Vehicle.CurrentLocation.").append(key).append("\":").append(value);
        }
    }
}
