import { spawn } from "node:child_process";

const profiles = {
  a: { name: "A", transferPort: "38456", devPort: "1420" },
  b: { name: "B", transferPort: "38457", devPort: "1421" },
};

const profileName = process.argv[2]?.toLowerCase();
const profile = profiles[profileName] ?? {
  name: process.env.FILETRANSFER_NAME ?? "FileTransfer",
  transferPort: process.env.FILETRANSFER_PORT ?? "38456",
  devPort: process.env.FILETRANSFER_DEV_PORT ?? "1420",
};

const env = {
  ...process.env,
  FILETRANSFER_NAME: profile.name,
  FILETRANSFER_PORT: profile.transferPort,
  FILETRANSFER_DEV_PORT: profile.devPort,
};

const config = {
  build: {
    devUrl: `http://127.0.0.1:${profile.devPort}`,
    beforeDevCommand: "node scripts/vite-dev.mjs",
  },
};

const child = spawn(
  "cargo",
  ["tauri", "dev", "--config", JSON.stringify(config)],
  {
    env,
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
