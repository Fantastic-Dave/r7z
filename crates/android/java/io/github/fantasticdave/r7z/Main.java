package io.github.fantasticdave.r7z;

/** The window. All of it is Rust, but for the file that arrives while it is open. */
public final class Main extends android.app.NativeActivity {
    @Override
    protected void onNewIntent(android.content.Intent i) {
        super.onNewIntent(i);
        setIntent(i);
    }
}
