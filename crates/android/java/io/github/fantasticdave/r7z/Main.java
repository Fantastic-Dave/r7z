package io.github.fantasticdave.r7z;

/** The window. All of it is Rust, but for the file that arrives while it is open. */
public final class Main extends android.app.NativeActivity {
    @Override
    protected void onNewIntent(android.content.Intent i) {
        super.onNewIntent(i);
        setIntent(i);
        nudge();
    }

    /** Has the window look at what has come. */
    private static native void nudge();

    static {
        System.loadLibrary("r7z_android");
    }
}
