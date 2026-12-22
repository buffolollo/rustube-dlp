package com.rustubedlp;

/**
 * Callback interface for streaming CLI output on the calling thread.
 *
 * <p>If either callback throws an exception, the native task is aborted and
 * the exception propagates back to the Java caller.
 */
public interface OutputListener {
    void onStdout(String chunk);

    void onStderr(String chunk);
}
