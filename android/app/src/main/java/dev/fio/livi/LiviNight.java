// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

package dev.fio.livi;

import android.content.res.Configuration;

final class LiviNight {
    private static Boolean told;

    private LiviNight() {}

    static void follow(Configuration config) {
        if ((config.uiMode & Configuration.UI_MODE_TYPE_MASK) != Configuration.UI_MODE_TYPE_CAR) {
            return;
        }
        boolean night = (config.uiMode & Configuration.UI_MODE_NIGHT_MASK) == Configuration.UI_MODE_NIGHT_YES;
        if (Boolean.valueOf(night).equals(told)) {
            return;
        }
        told = night;
        LiviActivity.telemetry("{\"nightMode\":" + night + "}");
    }
}
