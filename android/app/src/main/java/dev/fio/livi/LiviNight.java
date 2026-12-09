// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

package dev.fio.livi;

import android.app.UiModeManager;
import android.content.Context;
import android.content.res.Configuration;
import android.database.ContentObserver;
import android.os.Handler;
import android.os.Looper;
import android.provider.Settings;
import java.io.File;

final class LiviNight {
    private static final String FYT_PORT = "/dev/auto_serial";
    private static final String NIGHT_SETTING = "ui_night_mode";
    private static Boolean told;
    private static ContentObserver observer;
    private static Context observed;

    private LiviNight() {}

    static void start(Context context) {
        follow(context.getResources().getConfiguration());
        if (observer != null || !new File(FYT_PORT).exists()) {
            return;
        }
        UiModeManager modes = context.getSystemService(UiModeManager.class);
        if (modes == null) {
            return;
        }
        observer = new ContentObserver(new Handler(Looper.getMainLooper())) {
            @Override
            public void onChange(boolean selfChange) {
                if (car(context.getResources().getConfiguration())) {
                    return;
                }
                int mode = modes.getNightMode();
                if (mode == UiModeManager.MODE_NIGHT_YES || mode == UiModeManager.MODE_NIGHT_NO) {
                    tell(mode == UiModeManager.MODE_NIGHT_YES);
                }
            }
        };
        observed = context;
        context.getContentResolver()
                .registerContentObserver(Settings.Secure.getUriFor(NIGHT_SETTING), false, observer);
        observer.onChange(false);
    }

    static void stop() {
        if (observer != null) {
            observed.getContentResolver().unregisterContentObserver(observer);
            observer = null;
            observed = null;
        }
    }

    static void follow(Configuration config) {
        if (car(config)) {
            tell((config.uiMode & Configuration.UI_MODE_NIGHT_MASK) == Configuration.UI_MODE_NIGHT_YES);
        }
    }

    private static boolean car(Configuration config) {
        return (config.uiMode & Configuration.UI_MODE_TYPE_MASK) == Configuration.UI_MODE_TYPE_CAR;
    }

    private static void tell(boolean night) {
        if (Boolean.valueOf(night).equals(told)) {
            return;
        }
        told = night;
        LiviActivity.publish("{\"Vehicle.Cabin.Infotainment.HMI.DayNightMode\":\"" + (night ? "NIGHT" : "DAY") + "\"}");
    }
}
