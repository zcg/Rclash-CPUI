package io.rclash.cpui;

import android.content.Context;
import android.content.Intent;
import android.net.VpnService;
import android.os.Bundle;
import android.widget.Toast;
import dev.cpui.CpuiActivity;
import java.io.File;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.io.OutputStream;

public class MainActivity extends CpuiActivity {
    private static final int REQ_VPN = 9001;
    private String pendingYaml = "";
    private int pendingMtu = 1500;
    private String pendingLogLevel = "info";

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        nativeActivityCreated(this);
        new Thread(this::ensureBundledGeoDb).start();
    }

    @Override
    protected void onResume() {
        super.onResume();
        nativeActivityCreated(this);
        nativeUiResumed();
    }

    @Override
    protected void onStop() {
        super.onStop();
        nativeUiStopped();
    }

    @Override
    public void onTrimMemory(int level) {
        super.onTrimMemory(level);
        try {
            nativeTrimMemory(level);
        } catch (Throwable ignored) {
            // Native library may not be loaded yet during very early startup.
        }
    }

    private static native void nativeActivityCreated(MainActivity self);
    private static native void nativeTrimMemory(int level);
    private static native void nativeUiStopped();
    private static native void nativeUiResumed();
    private static native void nativeVpnPermissionDenied(String reason);

    private void ensureBundledGeoDb() {
        int[] resIds = { R.raw.country_mmdb, R.raw.geosite_dat, R.raw.asn_mmdb };
        String[] names = { "Country.mmdb", "GeoSite.dat", "ASN.mmdb" };
        File dir = new File(getFilesDir(), "geodb");
        if (!dir.exists()) dir.mkdirs();
        for (int i = 0; i < resIds.length; i++) {
            File out = new File(dir, names[i]);
            if (out.isFile() && out.length() > 0) continue;
            try (InputStream in = getResources().openRawResource(resIds[i]);
                 OutputStream os = new FileOutputStream(out)) {
                byte[] buf = new byte[65536];
                int n;
                while ((n = in.read(buf)) != -1) os.write(buf, 0, n);
            } catch (Exception ignored) {}
        }
    }

    public static boolean openUrl(String url) {
        try {
            Context ctx = appContext();
            if (ctx == null) return false;
            Intent i = new Intent(Intent.ACTION_VIEW, android.net.Uri.parse(url));
            i.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            ctx.startActivity(i);
            return true;
        } catch (Exception e) {
            return false;
        }
    }

    private static Context appContext() {
        try {
            Class<?> at = Class.forName("android.app.ActivityThread");
            java.lang.reflect.Method m = at.getDeclaredMethod("currentApplication");
            android.app.Application app = (android.app.Application) m.invoke(null);
            return app == null ? null : app.getApplicationContext();
        } catch (Exception e) {
            return null;
        }
    }

    public void requestLocalVpn(String yaml, int mtu, String logLevel) {
        runOnUiThread(() -> {
            pendingYaml = yaml;
            pendingMtu = mtu;
            pendingLogLevel = logLevel == null ? "info" : logLevel;
            Intent prepare = VpnService.prepare(this);
            if (prepare == null) {
                startVpnServiceInternal(pendingYaml, pendingMtu, pendingLogLevel);
            } else {
                try {
                    startActivityForResult(prepare, REQ_VPN);
                } catch (Exception e) {
                    Toast.makeText(this, "VPN permission dialog failed: " + e.getMessage(), Toast.LENGTH_LONG).show();
                    nativeVpnPermissionDenied("VPN permission dialog failed");
                }
            }
        });
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (requestCode == REQ_VPN) {
            if (resultCode == RESULT_OK) {
                startVpnServiceInternal(pendingYaml, pendingMtu, pendingLogLevel);
            } else {
                nativeVpnPermissionDenied("VPN permission was denied");
            }
        }
    }

    private void startVpnServiceInternal(String yaml, int mtu, String logLevel) {
        Intent intent = new Intent(getApplicationContext(), RclashVpnService.class);
        intent.setAction(RclashVpnService.ACTION_START);
        intent.putExtra(RclashVpnService.EXTRA_YAML, yaml);
        intent.putExtra(RclashVpnService.EXTRA_MTU, mtu);
        intent.putExtra(RclashVpnService.EXTRA_LOG_LEVEL, logLevel);
        intent.putExtra(RclashVpnService.EXTRA_HOME, getFilesDir().getAbsolutePath() + "/concord");
        startForegroundService(intent);
    }

    public void stopLocalVpn() {
        runOnUiThread(() -> {
            Intent intent = new Intent(getApplicationContext(), RclashVpnService.class);
            intent.setAction(RclashVpnService.ACTION_STOP);
            getApplicationContext().startService(intent);
        });
    }
}
