package com.rustubedlp;

/**
 * Immutable result returned by {@link RustubeDlp#run(String...)}.
 */
public final class ExecutionResult {
    public final int exitCode;
    public final String stdout;
    public final String stderr;

    public ExecutionResult(int exitCode, String stdout, String stderr) {
        this.exitCode = exitCode;
        this.stdout = stdout != null ? stdout : "";
        this.stderr = stderr != null ? stderr : "";
    }

    public boolean isSuccess() {
        return exitCode == 0;
    }

    @Override
    public String toString() {
        return "ExecutionResult{exitCode=" + exitCode
                + ", stdoutLen=" + stdout.length()
                + ", stderrLen=" + stderr.length() + "}";
    }
}
