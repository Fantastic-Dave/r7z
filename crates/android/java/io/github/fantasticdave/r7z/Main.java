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
     * The Rust side cannot let go of its window and take another, and Android
     * would wait for that for ever. A new process starts afresh instead.
     */
    @Override
    protected void onDestroy() {
        android.os.Process.killProcess(android.os.Process.myPid());
    }

    /** Has the window look at what has come. */
    private static native void nudge();

    static {
        System.loadLibrary("r7z_android");
    }
}
