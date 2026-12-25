package io.rclash.cpui;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.Intent;
import android.net.VpnService;
import android.os.Build;
import android.os.ParcelFileDescriptor;
import java.io.File;

/** Android system VPN service that hands its TUN descriptor to the in-process Concord engine. */
public class RclashVpnService extends VpnService {
    public static final String ACTION_START = "io.rclash.cpui.vpn.START";
    public static final String ACTION_STOP = "io.rclash.cpui.vpn.STOP";
    public static final String EXTRA_YAML = "yaml";
    public static final String EXTRA_MTU = "mtu";
    public static final String EXTRA_HOME = "home";
    public static final String EXTRA_LOG_LEVEL = "logLevel";

    private static volatile RclashVpnService active;
    private ParcelFileDescriptor tunFd;

    /** Called by Concord's platform-host protect callback from native threads. */
    public static boolean protectSocket(int fd) {
        RclashVpnService svc = active;
        if (svc == null) {
            return false;
        }
        return svc.protect(fd);
    }

    @Override
    public void onCreate() {
        super.onCreate();
        active = this;
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        String action = intent == null ? "" : intent.getAction();
        if (ACTION_STOP.equals(action)) {
            stopTunnel();
            active = null;
            return START_NOT_STICKY;
        }
        if (ACTION_START.equals(action) && intent != null) {
            String yaml = intent.getStringExtra(EXTRA_YAML);
            int mtu = intent.getIntExtra(EXTRA_MTU, 1500);
            String home = intent.getStringExtra(EXTRA_HOME);
            String logLevel = intent.getStringExtra(EXTRA_LOG_LEVEL);
            if (yaml == null || yaml.trim().isEmpty() || home == null) {
                nativeTunnelFailed("Profile YAML is empty");
                stopSelf();
                return START_NOT_STICKY;
            }
            stopping = false;
            startForegroundNotice();
            establishAndStart(yaml == null ? "" : yaml, mtu, home, logLevel == null ? "info" : logLevel);
        }
        return START_NOT_STICKY;
    }

    private void establishAndStart(String yaml, int mtu, String home, String logLevel) {
        try {
            if (tunFd != null) {
                return;
            }
            Builder builder = new Builder();
            builder.setSession("Rclash-CPUI");
            builder.setMtu(mtu);
            builder.addAddress("172.19.0.1", 30);
            builder.addRoute("0.0.0.0", 0);
            try {
                builder.addRoute("::", 0);
            } catch (Exception ignored) {}
            builder.addDnsServer("1.1.1.1");
            builder.addDnsServer("223.5.5.5");
            try {
                builder.allowBypass();
            } catch (Exception ignored) {}
            // Outbound sockets are protected via VpnService.protect (ConcordPlatformHost.protect).
            // Do not disallow this app: that would bypass the VPN for any socket protect() misses.
            tunFd = builder.establish();
            if (tunFd == null) {
                throw new IllegalStateException("VpnService.establish() returned null");
            }
            // Duplicate the descriptor because Concord takes ownership of the fd it adopts.
            ParcelFileDescriptor dup = tunFd.dup();
            int rawFd = dup.detachFd();
            File dir = new File(home);
            dir.mkdirs();
            nativeStartTunnel(rawFd, yaml, mtu, dir.getAbsolutePath(), logLevel);
        } catch (Exception e) {
            closeFd();
            nativeTunnelFailed(e.getMessage() == null ? e.toString() : e.getMessage());
            stopForeground(true);
            stopSelf();
        }
    }

    private volatile boolean stopping = false;

    private void stopTunnel() {
        if (stopping) {
            return;
        }
        stopping = true;
        try {
            nativeStopTunnel();
        } catch (Throwable ignored) {}
        closeFd();
        stopForeground(true);
        stopSelf();
    }

    private void closeFd() {
        if (tunFd != null) {
            try {
                tunFd.close();
            } catch (Exception ignored) {}
            tunFd = null;
        }
    }

    @Override
    public void onDestroy() {
        stopTunnel();
        active = null;
        super.onDestroy();
    }

    @Override
    public void onRevoke() {
        stopTunnel();
        super.onRevoke();
    }

    private void startForegroundNotice() {
        String channelId = "rclash_vpn";
        NotificationManager nm = getSystemService(NotificationManager.class);
        if (nm != null) {
            nm.createNotificationChannel(new NotificationChannel(
                    channelId, "Rclash-CPUI VPN", NotificationManager.IMPORTANCE_LOW));
        }
        PendingIntent open = PendingIntent.getActivity(
                this, 0, new Intent(this, MainActivity.class), PendingIntent.FLAG_IMMUTABLE);
        Notification.Builder b = Build.VERSION.SDK_INT >= Build.VERSION_CODES.O
                ? new Notification.Builder(this, channelId)
                : new Notification.Builder(this);
        b.setContentTitle("Rclash-CPUI VPN")
                .setContentText("VPN running (Concord embedded)")
                .setSmallIcon(android.R.drawable.ic_lock_lock)
                .setContentIntent(open)
                .setOngoing(true);
        startForeground(1, b.build());
    }

    private static native void nativeStartTunnel(int fd, String yaml, int mtu, String home, String logLevel);
    private static native void nativeStopTunnel();
    private static native void nativeTunnelFailed(String error);
}
