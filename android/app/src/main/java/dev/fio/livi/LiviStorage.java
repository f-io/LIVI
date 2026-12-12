// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

package dev.fio.livi;

import android.app.Activity;
import android.content.Intent;
import android.content.UriPermission;
import android.database.Cursor;
import android.hardware.usb.UsbConstants;
import android.hardware.usb.UsbDevice;
import android.hardware.usb.UsbManager;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import android.os.SystemClock;
import android.os.storage.StorageManager;
import android.os.storage.StorageVolume;
import android.provider.DocumentsContract;
import android.provider.DocumentsContract.Document;
import android.util.Log;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;

final class LiviStorage {
    static final int TREE_REQUEST = 4;
    private static final String TAG = "livi";
    private static final String AUTHORITY = "com.android.externalstorage.documents";
    private static final long SETTLE_MS = 5_000;
    private static final Map<String, Long> seen = new HashMap<>();
    private static final Set<String> asked = new HashSet<>();

    private LiviStorage() {}

    static synchronized String[] roots(Activity activity) {
        List<String> out = new ArrayList<>();
        for (UriPermission permission : activity.getContentResolver().getPersistedUriPermissions()) {
            String root = root(permission.getUri());
            if (root == null || !permission.isReadPermission()) {
                continue;
            }
            String name = name(activity, root);
            if (name != null) {
                out.add(root);
                out.add(name);
            }
        }
        offer(activity, !out.isEmpty());
        return out.toArray(new String[0]);
    }

    static String[] list(Activity activity, String root, String path) {
        Uri tree = DocumentsContract.buildTreeDocumentUri(AUTHORITY, root + ":");
        Uri children = DocumentsContract.buildChildDocumentsUriUsingTree(tree, root + ":" + path);
        String[] columns = {Document.COLUMN_DISPLAY_NAME, Document.COLUMN_MIME_TYPE};
        try (Cursor cursor = activity.getContentResolver().query(children, columns, null, null, null)) {
            if (cursor == null) {
                return null;
            }
            List<String> out = new ArrayList<>();
            while (cursor.moveToNext()) {
                boolean folder = Document.MIME_TYPE_DIR.equals(cursor.getString(1));
                out.add((folder ? "d" : "f") + cursor.getString(0));
            }
            return out.toArray(new String[0]);
        } catch (RuntimeException e) {
            Log.w(TAG, "[storage] " + root + ":" + path + " unreadable: " + e);
            return null;
        }
    }

    static int open(Activity activity, String root, String path) {
        Uri tree = DocumentsContract.buildTreeDocumentUri(AUTHORITY, root + ":");
        Uri document = DocumentsContract.buildDocumentUriUsingTree(tree, root + ":" + path);
        try (ParcelFileDescriptor file = activity.getContentResolver().openFileDescriptor(document, "r")) {
            return file == null ? -1 : file.detachFd();
        } catch (Exception e) {
            Log.w(TAG, "[storage] " + root + ":" + path + " does not open: " + e);
            return -1;
        }
    }

    static void granted(Activity activity, Intent data) {
        Uri tree = data.getData();
        if (tree == null) {
            return;
        }
        activity.getContentResolver().takePersistableUriPermission(tree, Intent.FLAG_GRANT_READ_URI_PERMISSION);
        Log.i(TAG, "[storage] reads " + tree);
    }

    private static String root(Uri uri) {
        if (!AUTHORITY.equals(uri.getAuthority()) || !DocumentsContract.isTreeUri(uri)) {
            return null;
        }
        String id = DocumentsContract.getTreeDocumentId(uri);
        if (id == null || !id.endsWith(":") || id.length() < 2) {
            return null;
        }
        return id.substring(0, id.length() - 1);
    }

    private static String name(Activity activity, String root) {
        Uri tree = DocumentsContract.buildTreeDocumentUri(AUTHORITY, root + ":");
        Uri document = DocumentsContract.buildDocumentUriUsingTree(tree, root + ":");
        String[] columns = {Document.COLUMN_DISPLAY_NAME};
        try (Cursor cursor = activity.getContentResolver().query(document, columns, null, null, null)) {
            if (cursor == null || !cursor.moveToFirst()) {
                return null;
            }
            String label = label(activity, root);
            return label == null ? cursor.getString(0) : label;
        } catch (RuntimeException e) {
            return null;
        }
    }

    private static String label(Activity activity, String root) {
        StorageManager storage = activity.getSystemService(StorageManager.class);
        if (storage != null) {
            for (StorageVolume volume : storage.getStorageVolumes()) {
                if (root.equals(volume.getUuid())) {
                    return volume.getDescription(activity);
                }
            }
        }
        return null;
    }

    private static void offer(Activity activity, boolean reachable) {
        UsbManager usb = activity.getSystemService(UsbManager.class);
        if (usb == null) {
            return;
        }
        long now = SystemClock.elapsedRealtime();
        Set<String> present = new HashSet<>();
        boolean ask = false;
        for (UsbDevice device : usb.getDeviceList().values()) {
            if (!storage(device)) {
                continue;
            }
            String id = device.getDeviceName();
            present.add(id);
            Long first = seen.get(id);
            if (first == null) {
                seen.put(id, now);
                Log.i(TAG, "[storage] USB storage " + id + " is on the bus");
            } else if (!reachable && now - first >= SETTLE_MS && asked.add(id)) {
                ask = true;
            }
        }
        seen.keySet().retainAll(present);
        asked.retainAll(present);
        if (ask) {
            Log.i(TAG, "[storage] asking for access to the USB storage");
            activity.runOnUiThread(() -> {
                try {
                    activity.startActivityForResult(picker(activity), TREE_REQUEST);
                } catch (RuntimeException e) {
                    Log.w(TAG, "[storage] no folder picker: " + e);
                }
            });
        }
    }

    private static Intent picker(Activity activity) {
        StorageManager storage = activity.getSystemService(StorageManager.class);
        if (storage != null) {
            for (StorageVolume volume : storage.getStorageVolumes()) {
                if (volume.isRemovable() && volume.getUuid() != null) {
                    return volume.createOpenDocumentTreeIntent();
                }
            }
        }
        return new Intent(Intent.ACTION_OPEN_DOCUMENT_TREE);
    }

    private static boolean storage(UsbDevice device) {
        for (int i = 0; i < device.getInterfaceCount(); i++) {
            if (device.getInterface(i).getInterfaceClass() == UsbConstants.USB_CLASS_MASS_STORAGE) {
                return true;
            }
        }
        return false;
    }
}
