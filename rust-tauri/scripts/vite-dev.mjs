import { spawn } from "node:child_process";

const port = process.env.FILETRANSFER_DEV_PORT ?? "1420";

const child = spawn(
  "vite",
  ["--host", "127.0.0.1", "--port", port, "--strictPort"],
  {
    stdio: "inherit",
    shell: process.platform === "win32",
  },
);

child.on("exit", (code, signal) => {
  if (signal) {
    process.kill(process.pid, signal);
    return;
  }
  process.exit(code ?? 0);
});
