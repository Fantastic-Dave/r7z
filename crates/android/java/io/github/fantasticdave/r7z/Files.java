package io.github.fantasticdave.r7z;

import android.content.ContentProvider;
import android.content.ContentValues;
import android.database.Cursor;
import android.database.MatrixCursor;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import android.webkit.MimeTypeMap;
import java.io.File;
import java.io.FileNotFoundException;
import java.util.Locale;

/**
 * Lets another app read a file that r7z asks it to open. Android only takes
 * this as a Java class. Nobody can ask for a file by himself: the provider is
 * not exported, and r7z grants each file one by one.
 */
public final class Files extends ContentProvider {
    @Override
    public boolean onCreate() {
        return true;
    }

    @Override
    public ParcelFileDescriptor openFile(Uri u, String mode) throws FileNotFoundException {
        return ParcelFileDescriptor.open(new File(u.getPath()), ParcelFileDescriptor.MODE_READ_ONLY);
    }

    @Override
    public Cursor query(Uri u, String[] want, String where, String[] args, String order) {
        File f = new File(u.getPath());
        String[] cols = want != null ? want : new String[] {"_display_name", "_size"};
        MatrixCursor c = new MatrixCursor(cols, 1);
        MatrixCursor.RowBuilder r = c.newRow();
        for (String s : cols) {
            r.add("_display_name".equals(s) ? f.getName() : "_size".equals(s) ? (Object) f.length() : null);
        }
        return c;
    }

    @Override
    public String getType(Uri u) {
        String n = u.getPath();
        String x = n.substring(n.lastIndexOf('.') + 1).toLowerCase(Locale.ROOT);
        String t = MimeTypeMap.getSingleton().getMimeTypeFromExtension(x);
        return t != null ? t : "application/octet-stream";
    }

    @Override
    public Uri insert(Uri u, ContentValues v) {
        return null;
    }

    @Override
    public int delete(Uri u, String where, String[] args) {
        return 0;
    }

    @Override
    public int update(Uri u, ContentValues v, String where, String[] args) {
        return 0;
    }
}
