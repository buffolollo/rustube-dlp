import com.rustubedlp.ExecutionResult;
import com.rustubedlp.OutputListener;
import com.rustubedlp.RustubeDlp;

import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.atomic.AtomicReference;

public final class RustubeDlpJniTest {
    private static void assertTrue(boolean cond, String msg) {
        if (!cond) {
            throw new AssertionError("ASSERTION FAILED: " + msg);
        }
    }

    private static void assertEquals(Object expected, Object actual, String msg) {
        if (expected == null ? actual != null : !expected.equals(actual)) {
            throw new AssertionError("ASSERTION FAILED: " + msg + " (expected=" + expected + ", actual=" + actual + ")");
        }
    }

    public static void main(String[] args) throws Exception {
        // 1. Version
        String ver = RustubeDlp.version();
        assertEquals("0.1.3", ver, "library version");
        System.out.println("[PASS] version: " + ver);

        // 2. --version
        ExecutionResult rVer = RustubeDlp.run("--version");
        assertEquals(0, rVer.exitCode, "--version exit code");
        assertTrue(rVer.stdout.contains("rustube-dlp"), "--version stdout: " + rVer.stdout);
        assertEquals("", rVer.stderr, "--version stderr");
        assertTrue(rVer.isSuccess(), "--version isSuccess");
        System.out.println("[PASS] --version");

        // 3. --help
        ExecutionResult rHelp = RustubeDlp.run("--help");
        assertEquals(0, rHelp.exitCode, "--help exit code");
        assertTrue(rHelp.stdout.contains("--format"), "--help contains --format");
        assertTrue(rHelp.stdout.contains("--cache-dir"), "--help contains --cache-dir");
        assertTrue(rHelp.stdout.contains("--no-cache-dir"), "--help contains --no-cache-dir");
        assertEquals("", rHelp.stderr, "--help stderr");
        System.out.println("[PASS] --help");

        // 4. Invalid flag
        ExecutionResult rBad = RustubeDlp.run("--nonexistent-flag");
        assertTrue(rBad.exitCode != 0, "--nonexistent-flag exit code != 0");
        assertEquals("", rBad.stdout, "--nonexistent-flag stdout");
        assertTrue(rBad.stderr.contains("unexpected argument"), "--nonexistent-flag stderr: " + rBad.stderr);
        System.out.println("[PASS] invalid flag");

        // 5. Empty args
        ExecutionResult rEmpty = RustubeDlp.run();
        assertEquals(1, rEmpty.exitCode, "empty args exit code");
        assertEquals("", rEmpty.stdout, "empty args stdout");
        assertTrue(rEmpty.stderr.contains("no URL or search query given"), "empty args stderr: " + rEmpty.stderr);
        System.out.println("[PASS] empty args");

        // 6. Unicode / 4-byte emoji round-trip (UTF-16 JNI path)
        String emojiToken = "🎵🔥日本語";
        ExecutionResult rEmoji = RustubeDlp.run("--default-search", emojiToken, "abc");
        assertEquals(1, rEmoji.exitCode, "emoji exit code");
        assertTrue(rEmoji.stderr.contains(emojiToken), "emoji round-trip missing in stderr: " + rEmoji.stderr);
        System.out.println("[PASS] emoji UTF-16 round-trip");

        // 7. Streaming OutputListener on calling thread
        final Thread caller = Thread.currentThread();
        final StringBuilder streamOut = new StringBuilder();
        final StringBuilder streamErr = new StringBuilder();
        final AtomicInteger wrongThread = new AtomicInteger(0);
        int sCode = RustubeDlp.run(new String[]{"--help"}, new OutputListener() {
            @Override
            public void onStdout(String chunk) {
                if (Thread.currentThread() != caller) wrongThread.incrementAndGet();
                streamOut.append(chunk);
            }

            @Override
            public void onStderr(String chunk) {
                if (Thread.currentThread() != caller) wrongThread.incrementAndGet();
                streamErr.append(chunk);
            }
        });
        assertEquals(0, sCode, "streaming --help exit code");
        assertEquals(0, wrongThread.get(), "streaming callback ran on wrong thread");
        assertTrue(streamOut.toString().contains("--format"), "streaming stdout contains --format");
        assertEquals("", streamErr.toString(), "streaming stderr empty");

        final StringBuilder badStreamErr = new StringBuilder();
        int badStreamCode = RustubeDlp.run(new String[]{"--nonexistent-flag"}, new OutputListener() {
            @Override
            public void onStdout(String chunk) {
            }

            @Override
            public void onStderr(String chunk) {
                if (Thread.currentThread() != caller) wrongThread.incrementAndGet();
                badStreamErr.append(chunk);
            }
        });
        assertTrue(badStreamCode != 0, "streaming invalid flag exit code");
        assertEquals(0, wrongThread.get(), "streaming stderr callback ran on wrong thread");
        assertTrue(badStreamErr.toString().contains("unexpected argument"), "streaming invalid flag stderr");
        System.out.println("[PASS] streaming OutputListener");

        // 7b. Exception propagation from OutputListener callback
        boolean caughtBoom = false;
        try {
            RustubeDlp.run(new String[]{"--help"}, new OutputListener() {
                @Override
                public void onStdout(String chunk) {
                    throw new RuntimeException("boom");
                }

                @Override
                public void onStderr(String chunk) {
                }
            });
        } catch (RuntimeException e) {
            caughtBoom = "boom".equals(e.getMessage());
        }
        assertTrue(caughtBoom, "expected RuntimeException('boom') to propagate from callback");
        System.out.println("[PASS] callback exception propagation");

        // 8. Concurrency stress test: 16 threads x 20 iterations = 320 calls
        final int numThreads = 16;
        final int iters = 20;
        final AtomicReference<Throwable> firstErr = new AtomicReference<Throwable>(null);
        List<Thread> threads = new ArrayList<Thread>(numThreads);
        long t0 = System.nanoTime();
        for (int t = 0; t < numThreads; t++) {
            final int tid = t;
            Thread th = new Thread(new Runnable() {
                @Override
                public void run() {
                    try {
                        for (int i = 0; i < iters; i++) {
                            int mode = (tid + i) % 6;
                            if (mode == 0) {
                                ExecutionResult r = RustubeDlp.run("--version");
                                assertEquals(0, r.exitCode, "t" + tid + " --version");
                                assertTrue(r.stdout.contains("rustube-dlp"), "t" + tid + " --version stdout");
                                assertEquals("", r.stderr, "t" + tid + " --version stderr");
                            } else if (mode == 1) {
                                ExecutionResult r = RustubeDlp.run("--help");
                                assertEquals(0, r.exitCode, "t" + tid + " --help");
                                assertTrue(r.stdout.contains("--cache-dir"), "t" + tid + " --help stdout");
                                assertEquals("", r.stderr, "t" + tid + " --help stderr");
                            } else if (mode == 2) {
                                ExecutionResult r = RustubeDlp.run("--nonexistent-flag");
                                assertTrue(r.exitCode != 0, "t" + tid + " invalid flag");
                                assertEquals("", r.stdout, "t" + tid + " invalid flag stdout");
                                assertTrue(r.stderr.contains("unexpected argument"), "t" + tid + " invalid flag stderr");
                            } else if (mode == 3) {
                                ExecutionResult r = RustubeDlp.run();
                                assertEquals(1, r.exitCode, "t" + tid + " empty");
                                assertEquals("", r.stdout, "t" + tid + " empty stdout");
                                assertTrue(r.stderr.contains("no URL or search query given"), "t" + tid + " empty stderr");
                            } else if (mode == 4) {
                                String tok = "🎵🔥日本語-" + tid + "-" + i;
                                ExecutionResult r = RustubeDlp.run("--default-search", tok, "abc");
                                assertEquals(1, r.exitCode, "t" + tid + " emoji");
                                assertEquals("", r.stdout, "t" + tid + " emoji stdout");
                                assertTrue(r.stderr.contains(tok), "t" + tid + " emoji token missing: " + r.stderr);
                            } else {
                                final StringBuilder sb = new StringBuilder();
                                final Thread me = Thread.currentThread();
                                int rc = RustubeDlp.run(new String[]{"--version"}, new OutputListener() {
                                    @Override
                                    public void onStdout(String chunk) {
                                        assertEquals(me, Thread.currentThread(), "callback thread");
                                        sb.append(chunk);
                                    }

                                    @Override
                                    public void onStderr(String chunk) {
                                        assertEquals(me, Thread.currentThread(), "callback err thread");
                                    }
                                });
                                assertEquals(0, rc, "t" + tid + " stream");
                                assertTrue(sb.toString().contains("rustube-dlp"), "t" + tid + " stream stdout");
                            }
                        }
                    } catch (Throwable ex) {
                        firstErr.compareAndSet(null, ex);
                    }
                }
            });
            threads.add(th);
            th.start();
        }
        for (Thread th : threads) {
            th.join();
        }
        long elapsedMs = (System.nanoTime() - t0) / 1_000_000L;
        if (firstErr.get() != null) {
            throw new AssertionError("Concurrency test failed", firstErr.get());
        }
        System.out.println("[PASS] concurrency stress (" + (numThreads * iters) + " calls across " + numThreads + " threads in " + elapsedMs + " ms)");
        System.out.println("ALL JNI TESTS PASSED");
    }
}
