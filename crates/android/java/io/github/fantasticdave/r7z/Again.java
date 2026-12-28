package io.github.fantasticdave.r7z;

import android.content.Intent;
import android.os.Bundle;
import android.os.Process;

/**
 * Opens r7z again after Android has taken its window for a change of settings
 * that it could not follow. Runs as a process of its own, since the other one
 * has to end first.
 */
public final class Again extends android.app.Activity {
    @Override
    protected void onCreate(Bundle b) {
        super.onCreate(b);
        Process.killProcess(getIntent().getIntExtra("pid", 0));
        Intent i = getIntent().getParcelableExtra("intent");
        if (i != null) {
            startActivity(i);
        }
        finish();
        Runtime.getRuntime().exit(0);
    }
}
