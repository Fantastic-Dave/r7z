package io.github.fantasticdave.r7z;

/** The window. All of it is Rust, but for the file that arrives while it is open. */
public final class Main extends android.app.NativeActivity {
    @Override
    protected void onNewIntent(android.content.Intent i) {
        super.onNewIntent(i);
        setIntent(i);
        nudge();
    }

    /**
     * Before Android 10 the system throws the surface away here, but only says so once the
     * app is back in front, when Rust may already have drawn on what is no longer there.
     */
    @Override
    protected void onStop() {
        super.onStop();
        if (android.os.Build.VERSION.SDK_INT < 29) {
            surfaceDestroyed(null);
        }
    }

    /** Turned, resized, or gone dark. */
    @Override
    public void onConfigurationChanged(android.content.res.Configuration c) {
        super.onConfigurationChanged(c);
        nudge();
    }

    /** Has the system's bars follow the colours of the window. Called by Rust. */
    void bars(boolean dark) {
        runOnUiThread(() -> {
            int c = dark ? 0xFF2C2C2C : 0xFFF7F7F7;
            getWindow().setStatusBarColor(c);
            getWindow().setNavigationBarColor(c);
            int light = android.view.View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR | android.view.View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR;
            android.view.View v = getWindow().getDecorView();
            v.setSystemUiVisibility(dark ? v.getSystemUiVisibility() & ~light : v.getSystemUiVisibility() | light);
        });
    }

    private final long since = android.os.SystemClock.elapsedRealtime();

    /**
     * The Rust side cannot let go of its window and take another, and Android
     * would wait for that for ever. A new process starts afresh instead: when
     * the person comes back, or at once if he never left.
     */
    @Override
    protected void onDestroy() {
        if (isChangingConfigurations()) {
            // Not for ever, should it happen again right after each start.
            boolean quick = android.os.SystemClock.elapsedRealtime() - since < 10000;
            int n = quick ? getIntent().getIntExtra("again", 0) + 1 : 1;
            if (n <= 5) {
                android.content.Intent i = new android.content.Intent(getIntent());
                i.setClass(this, Main.class).putExtra("again", n);
                i.addFlags(android.content.Intent.FLAG_ACTIVITY_NEW_TASK | android.content.Intent.FLAG_ACTIVITY_CLEAR_TASK);
                startActivity(new android.content.Intent(this, Again.class).putExtra("intent", i).putExtra("pid", android.os.Process.myPid())
                    .addFlags(android.content.Intent.FLAG_ACTIVITY_NEW_TASK));
                try {
                    // The helper ends this process, once it is there.
                    Thread.sleep(3000);
                } catch (InterruptedException e) {
                    // Then it ends now.
                }
            }
        }
        android.os.Process.killProcess(android.os.Process.myPid());
    }

    /** Has the window look at what has come. */
    private static native void nudge();

    static {
        System.loadLibrary("r7z_android");
    }
}
