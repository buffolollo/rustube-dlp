package com.rustubedlp;

import java.util.List;

/**
 * Thread-safe JNI wrapper around the native {@code rustube_dlp} shared library.
 *
 * <p>The native Tokio runtime and HTTP/TLS connection pools remain resident in
 * RAM across calls, so no child process is spawned per invocation. Multiple
 * Java threads may invoke {@code run(...)} concurrently; stdout and stderr are
 * strictly isolated per call.
 */
public final class RustubeDlp {
    private static boolean loaded = false;

    private RustubeDlp() {
    }

    /**
     * Load {@code rustube_dlp} from {@code java.library.path} (or Android {@code jniLibs}).
     */
    public static synchronized void load() {
        if (!loaded) {
            System.loadLibrary("rustube_dlp");
            loaded = true;
        }
    }

    /**
     * Load the native library from an explicit absolute file path
     * (convenient on Windows/Linux desktop applications).
     */
    public static synchronized void load(String libraryPath) {
        if (!loaded) {
            System.load(libraryPath);
            loaded = true;
        }
    }

    private static synchronized void ensureLoaded() {
        if (!loaded) {
            System.loadLibrary("rustube_dlp");
            loaded = true;
        }
    }

    /**
     * Execute the library using the exact same arguments as the {@code rustube-dlp} CLI.
     */
    public static ExecutionResult run(String... args) {
        ensureLoaded();
        String[] safeArgs = args != null ? args : new String[0];
        String[] res = nativeExecute(safeArgs);
        if (res == null || res.length < 3) {
            throw new IllegalStateException("nativeExecute returned invalid result");
        }
        int exitCode;
        try {
            exitCode = Integer.parseInt(res[0]);
        } catch (NumberFormatException e) {
            exitCode = 1;
        }
        return new ExecutionResult(exitCode, res[1], res[2]);
    }

    /**
     * Execute the library using a list of CLI arguments.
     */
    public static ExecutionResult run(List<String> args) {
        String[] arr = args != null ? args.toArray(new String[0]) : new String[0];
        return run(arr);
    }

    /**
     * Execute the library while streaming stdout/stderr chunks to {@code listener}
     * on the calling thread.
     */
    public static int run(String[] args, OutputListener listener) {
        ensureLoaded();
        String[] safeArgs = args != null ? args : new String[0];
        return nativeExecuteStreaming(safeArgs, listener);
    }

    /**
     * Execute the library while streaming stdout/stderr chunks to {@code listener}
     * on the calling thread.
     */
    public static int run(List<String> args, OutputListener listener) {
        String[] arr = args != null ? args.toArray(new String[0]) : new String[0];
        return run(arr, listener);
    }

    /**
     * Return the native library version string.
     */
    public static String version() {
        ensureLoaded();
        return nativeVersion();
    }

    private static native String[] nativeExecute(String[] args);

    private static native int nativeExecuteStreaming(String[] args, OutputListener listener);

    private static native String nativeVersion();
}
