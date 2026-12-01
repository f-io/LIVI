// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

package dev.fio.livi;

import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.ServiceConnection;
import android.os.Binder;
import android.os.IBinder;
import android.os.Parcel;
import android.os.RemoteException;
import android.util.Log;

/**
 * Steering wheel keys on FYT head units.
 *
 * <p>The MCU service com.syu.ms takes the wheel keys and hands them to whoever registered for
 * them on its toolkit service, and only to a projection app while {@code sys.carlink.type} names
 * one (the native side sets that). While a projection runs, LIVI registers for the key update of
 * module 0 and passes each key on as the Android key code it carries.
 */
final class LiviFytKeys implements ServiceConnection {
    private static final String TAG = "livi";
    private static final String MS = "com.syu.ms";
    private static final String TOOLKIT = "app.ToolkitService";
    private static final String TOOLKIT_IFACE = "com.syu.ipc.IRemoteToolkit";
    private static final String MODULE_IFACE = "com.syu.ipc.IRemoteModule";
    private static final String CALLBACK_IFACE = "com.syu.ipc.IModuleCallback";
    private static final int TOOLKIT_GET_MODULE = 1;
    private static final int MODULE_REGISTER = 3;
    private static final int MODULE_UNREGISTER = 4;
    private static final int CALLBACK_UPDATE = 1;
    private static final int MAIN_MODULE = 0;
    private static final int KEY_UPDATE = 133;

    private static LiviFytKeys bound;

    private final LiviActivity activity;
    private final Binder callback = new Binder() {
        {
            attachInterface(null, CALLBACK_IFACE);
        }

        @Override
        protected boolean onTransact(int code, Parcel data, Parcel reply, int flags)
                throws RemoteException {
            if (code != CALLBACK_UPDATE) {
                return super.onTransact(code, data, reply, flags);
            }
            data.enforceInterface(CALLBACK_IFACE);
            int update = data.readInt();
            int[] ints = data.createIntArray();
            if (update == KEY_UPDATE && ints != null && ints.length > 0) {
                Log.i(TAG, "[fyt] wheel key " + ints[0]);
                activity.wheel(ints[0]);
            }
            return true;
        }
    };
    private IBinder module;

    private LiviFytKeys(LiviActivity activity) {
        this.activity = activity;
    }

    static synchronized void follow(LiviActivity activity, int kind) {
        if (kind != 0 && bound == null) {
            LiviFytKeys keys = new LiviFytKeys(activity);
            Intent intent = new Intent().setClassName(MS, TOOLKIT);
            try {
                if (activity.bindService(intent, keys, Context.BIND_AUTO_CREATE)) {
                    bound = keys;
                }
            } catch (SecurityException e) {
                Log.w(TAG, "[fyt] wheel keys: " + e);
            }
        } else if (kind == 0 && bound != null) {
            bound.release();
            bound = null;
        }
    }

    private void release() {
        if (module != null) {
            transact(module, MODULE_UNREGISTER, MODULE_IFACE, data -> {
                data.writeStrongBinder(callback);
                data.writeInt(KEY_UPDATE);
            });
            module = null;
        }
        try {
            activity.unbindService(this);
        } catch (IllegalArgumentException e) {
            // Already gone with the service.
        }
    }

    @Override
    public void onServiceConnected(ComponentName name, IBinder toolkit) {
        Parcel data = Parcel.obtain();
        Parcel reply = Parcel.obtain();
        try {
            data.writeInterfaceToken(TOOLKIT_IFACE);
            data.writeInt(MAIN_MODULE);
            toolkit.transact(TOOLKIT_GET_MODULE, data, reply, 0);
            reply.readException();
            module = reply.readStrongBinder();
        } catch (RemoteException | RuntimeException e) {
            Log.w(TAG, "[fyt] wheel keys: " + e);
        } finally {
            data.recycle();
            reply.recycle();
        }
        if (module == null) {
            Log.w(TAG, "[fyt] com.syu.ms has no main module, the wheel keys stay with it");
            return;
        }
        boolean registered = transact(module, MODULE_REGISTER, MODULE_IFACE, out -> {
            out.writeStrongBinder(callback);
            out.writeInt(KEY_UPDATE);
            out.writeInt(1);
        });
        if (registered) {
            Log.i(TAG, "[fyt] the wheel keys come to LIVI");
        }
    }

    @Override
    public void onServiceDisconnected(ComponentName name) {
        module = null;
    }

    private interface Args {
        void write(Parcel data);
    }

    private static boolean transact(IBinder to, int code, String iface, Args args) {
        Parcel data = Parcel.obtain();
        Parcel reply = Parcel.obtain();
        try {
            data.writeInterfaceToken(iface);
            args.write(data);
            to.transact(code, data, reply, 0);
            reply.readException();
            return true;
        } catch (RemoteException | RuntimeException e) {
            Log.w(TAG, "[fyt] wheel keys: " + e);
            return false;
        } finally {
            data.recycle();
            reply.recycle();
        }
    }
}
