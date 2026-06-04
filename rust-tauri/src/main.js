import "./styles.css";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";

const appState = {
  localDevice: null,
  peers: [],
  backendReady: false,
  error: null,
  incomingRequest: null,
  busyPeer: null,
  receiveDir: "读取中",
};

let transfers = [
  {
    id: "demo-1",
    name: "等待设备连接",
    peer: "选择附近设备后可以发送单个真实文件",
    status: "idle",
    progress: 0,
    speed: "--",
  },
];

function escapeHtml(value) {
  return String(value)
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&#039;");
}

function formatOs(os) {
  const names = {
    macos: "macOS",
    windows: "Windows",
    linux: "Linux",
  };
  return names[os] ?? os;
}

function formatSize(bytes) {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) {
    return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
  }
  return `${(bytes / 1024 / 1024 / 1024).toFixed(1)} GB`;
}

function formatSpeed(bytesPerSecond) {
  if (!bytesPerSecond) return "--";
  return `${formatSize(bytesPerSecond)}/s`;
}

function clampProgress(value) {
  return Math.max(0, Math.min(100, Math.round(Number(value) || 0)));
}

function isTransferActive(transfer) {
  return ["pending", "accepted", "sending", "receiving"].includes(transfer.status);
}

function compactPath(path) {
  const value = String(path || "");
  if (value.length <= 58) return value;
  const separator = value.includes("\\") ? "\\" : "/";
  const parts = value.split(/[\\/]/).filter(Boolean);
  if (parts.length <= 2) return value;
  return `${parts[0]}${separator}...${separator}${parts.slice(-2).join(separator)}`;
}

function renderPeerList() {
  const peers = appState.peers;

  if (peers.length === 0) {
    return `
      <div class="empty-state">
        <div class="empty-icon">--</div>
        <h2>暂无附近设备</h2>
        <p>${appState.backendReady ? "当另一台电脑打开 FileTransfer 后，会自动出现在这里。" : "正在等待 Tauri 后端连接。"}</p>
      </div>
    `;
  }

  return peers
    .map(
      (peer) => `
        <article class="peer-row">
          <span class="peer-status" title="在线"></span>
          <div>
            <strong>${escapeHtml(peer.device_name)}</strong>
            <span>${escapeHtml(formatOs(peer.os))} · ${escapeHtml(peer.address)}:${peer.port}</span>
          </div>
          <button class="icon-button send-request-button" data-peer="${escapeHtml(peer.service_name)}" title="选择并发送文件" ${appState.busyPeer === peer.service_name ? "disabled" : ""}>
            ${appState.busyPeer === peer.service_name ? "Waiting" : "Send"}
          </button>
        </article>
      `,
    )
    .join("");
}

function renderTransferList() {
  return transfers
    .map(
      (transfer) => {
        const progress = clampProgress(transfer.progress);
        const canCancel = isTransferActive(transfer);
        return `
        <article class="transfer-row">
          <div class="transfer-info">
            <strong>${transfer.name}</strong>
            <span>${transfer.peer}</span>
          </div>
          <div class="transfer-progress" aria-label="传输进度">
            <span style="width: ${progress}%"></span>
          </div>
          <div class="transfer-meta">
            <span>${progress}%</span>
            <span>${escapeHtml(transfer.speed)}</span>
            <span>${escapeHtml(transfer.status)}</span>
          </div>
          <button class="icon-button cancel-transfer-button" data-transfer="${escapeHtml(transfer.id)}" title="取消传输" ${canCancel ? "" : "disabled"}>
            Cancel
          </button>
        </article>
      `;
      },
    )
    .join("");
}

function renderIncomingDialog() {
  const request = appState.incomingRequest;
  if (!request) return "";

  const fileList = request.files
    .map(
      (file) => `
        <li>
          <span>${escapeHtml(file.name)}</span>
          <strong>${formatSize(file.size)}</strong>
        </li>
      `,
    )
    .join("");

  return `
    <div class="modal-backdrop">
      <section class="request-dialog" role="dialog" aria-modal="true" aria-labelledby="incoming-title">
        <p class="eyebrow">Incoming request</p>
        <h2 id="incoming-title">${escapeHtml(request.from.device_name)} 想发送文件给你</h2>
        <ul class="file-list">${fileList}</ul>
        <div class="dialog-actions">
          <button class="icon-button" id="reject-request">拒绝</button>
          <button class="primary-button" id="accept-request">接收</button>
        </div>
      </section>
    </div>
  `;
}

function render() {
  const localName = appState.localDevice?.device_name ?? "本机在线";
  const localDetail = appState.localDevice
    ? `${formatOs(appState.localDevice.os)} · 端口 ${appState.localDevice.port}`
    : appState.error ?? "等待局域网设备发现";

  document.querySelector("#app").innerHTML = `
    <main class="shell">
      <header class="topbar">
        <div>
          <p class="eyebrow">LAN File Transfer</p>
          <h1>FileTransfer</h1>
        </div>
        <div class="device-card">
          <span class="status-dot"></span>
          <div>
            <strong>${escapeHtml(localName)}</strong>
            <span>${escapeHtml(localDetail)}</span>
          </div>
        </div>
      </header>

      <section class="workspace">
        <aside class="panel peers-panel">
          <div class="panel-heading">
            <div>
              <p class="eyebrow">Peers</p>
              <h2>附近设备</h2>
            </div>
            <button class="icon-button" id="refresh-peers" title="刷新设备列表">Refresh</button>
          </div>
          <div class="peer-list">${renderPeerList()}</div>
        </aside>

        <section class="panel transfers-panel">
          <div class="panel-heading">
            <div>
              <p class="eyebrow">Transfers</p>
              <h2>传输任务</h2>
            </div>
            <button class="primary-button" disabled>选择文件</button>
          </div>
          <div class="receive-dir-row">
            <div>
              <span>接收目录</span>
              <strong title="${escapeHtml(appState.receiveDir)}">${escapeHtml(compactPath(appState.receiveDir))}</strong>
            </div>
            <button class="icon-button" id="change-receive-dir" title="选择接收目录">Change</button>
          </div>
          <div class="transfer-list">${renderTransferList()}</div>
        </section>
      </section>
      ${renderIncomingDialog()}
    </main>
  `;

  document
    .querySelector("#refresh-peers")
    ?.addEventListener("click", () => refreshDiscovery());

  document.querySelectorAll(".send-request-button").forEach((button) => {
    button.addEventListener("click", () => sendSelectedFile(button.dataset.peer));
  });

  document
    .querySelector("#accept-request")
    ?.addEventListener("click", () => respondIncomingRequest(true));

  document
    .querySelector("#reject-request")
    ?.addEventListener("click", () => respondIncomingRequest(false));

  document
    .querySelector("#change-receive-dir")
    ?.addEventListener("click", () => chooseReceiveDir());

  document.querySelectorAll(".cancel-transfer-button").forEach((button) => {
    button.addEventListener("click", () => cancelTransfer(button.dataset.transfer));
  });
}

async function loadReceiveDir() {
  try {
    appState.receiveDir = await invoke("get_receive_dir");
  } catch (error) {
    appState.receiveDir = "无法读取接收目录";
    console.warn("Failed to load receive directory", error);
  }
}

async function chooseReceiveDir() {
  try {
    const directory = await open({
      multiple: false,
      directory: true,
      title: "选择接收目录",
    });
    if (!directory || Array.isArray(directory)) return;

    appState.receiveDir = await invoke("set_receive_dir", {
      path: directory,
    });
  } catch (error) {
    transfers = transfers.filter((item) => item.id !== "demo-1");
    transfers.unshift({
      id: crypto.randomUUID(),
      name: "设置接收目录失败",
      peer: appState.receiveDir,
      status: "failed",
      progress: 0,
      speed: String(error),
    });
  }
  render();
}

async function sendSelectedFile(peerServiceName) {
  const peer = appState.peers.find((item) => item.service_name === peerServiceName);
  if (!peer) return;

  let filePath = null;
  try {
    filePath = await open({
      multiple: false,
      directory: false,
      title: `发送文件到 ${peer.device_name}`,
    });
  } catch (error) {
    transfers = transfers.filter((item) => item.id !== "demo-1");
    transfers.unshift({
      id: crypto.randomUUID(),
      name: "选择文件失败",
      peer: peer.device_name,
      status: "failed",
      progress: 0,
      speed: String(error),
    });
    render();
    return;
  }

  if (!filePath || Array.isArray(filePath)) return;

  const transferId = crypto.randomUUID();
  transfers = transfers.filter((item) => item.id !== "demo-1");
  transfers.unshift({
    id: transferId,
    name: filePath.split(/[\\/]/).pop() || "发送文件",
    peer: `等待 ${peer.device_name} 确认`,
    status: "pending",
    progress: 10,
    speed: "--",
  });
  appState.busyPeer = peerServiceName;
  render();

  try {
    const outcome = await invoke("send_file_transfer", {
      peerServiceName,
      filePath,
      requestId: transferId,
    });

    transfers = transfers.map((item) => {
      if (item.id !== transferId) return item;
      if (item.status === "cancelled") return item;
      return {
        ...item,
        peer: peer.device_name,
        status: outcome.accepted ? "sent" : outcome.reason ?? "rejected",
        progress: outcome.accepted ? 100 : 0,
        speed: outcome.accepted ? "已发送" : "已拒绝",
      };
    });
  } catch (error) {
    transfers = transfers.map((item) => {
      if (item.id !== transferId) return item;
      if (item.status === "cancelled") return item;
      return {
        ...item,
        peer: peer.device_name,
        status: String(error).includes("cancelled") ? "cancelled" : "failed",
        progress: 0,
        speed: String(error),
      };
    });
  } finally {
    appState.busyPeer = null;
    render();
  }
}

async function cancelTransfer(transferId) {
  if (!transferId || transferId === "demo-1") return;

  transfers = transfers.map((item) => {
    if (item.id !== transferId) return item;
    return {
      ...item,
      status: "cancelled",
      speed: "已取消",
    };
  });
  render();

  try {
    await invoke("cancel_transfer", {
      requestId: transferId,
    });
  } catch (error) {
    console.warn("Failed to cancel transfer", error);
  }
}

async function respondIncomingRequest(accepted) {
  const request = appState.incomingRequest;
  if (!request) return;

  try {
    await invoke("respond_transfer_request", {
      requestId: request.request_id,
      accepted,
    });

    transfers = transfers.filter((item) => item.id !== "demo-1");
    transfers.unshift({
      id: request.request_id,
      name: request.files.map((file) => file.name).join(", "),
      peer: request.from.device_name,
      status: accepted ? "accepted" : "rejected",
      progress: 0,
      speed: accepted ? "等待传输" : "已拒绝",
    });
  } catch (error) {
    console.warn("Failed to respond to transfer request", error);
  } finally {
    appState.incomingRequest = null;
    render();
  }
}

async function refreshDiscovery() {
  try {
    const [localDevice, peers] = await Promise.all([
      invoke("get_local_device"),
      invoke("list_peers"),
    ]);
    appState.localDevice = localDevice;
    appState.peers = peers;
    appState.backendReady = true;
    appState.error = null;
  } catch (error) {
    appState.backendReady = false;
    appState.error = "请在 Tauri 桌面环境中运行";
    console.warn("Tauri backend is not available yet", error);
  }

  render();
}

listen("incoming_transfer_request", (event) => {
  appState.incomingRequest = event.payload;
  render();
});

listen("file_received", (event) => {
  const received = event.payload;
  let didUpdate = false;
  transfers = transfers.map((item) => {
    if (item.id !== received.request_id) return item;
    didUpdate = true;
    if (item.status === "cancelled") return item;
    return {
      ...item,
      name: received.file_name,
      status: "received",
      progress: 100,
      speed: "已保存",
      peer: `保存到 ${received.saved_path}`,
    };
  });
  if (!didUpdate) {
    transfers.unshift({
      id: received.request_id,
      name: received.file_name,
      peer: `保存到 ${received.saved_path}`,
      status: "received",
      progress: 100,
      speed: "已保存",
    });
  }
  render();
});

listen("transfer_progress", (event) => {
  const progress = event.payload;
  let didUpdate = false;

  transfers = transfers.map((item) => {
    if (item.id !== progress.request_id) return item;
    didUpdate = true;
    if (item.status === "cancelled") return item;
    return {
      ...item,
      name: progress.file_name || item.name,
      status: progress.status,
      progress: clampProgress(progress.progress),
      speed: formatSpeed(progress.speed_bps),
    };
  });

  if (!didUpdate) {
    transfers = transfers.filter((item) => item.id !== "demo-1");
    transfers.unshift({
      id: progress.request_id,
      name: progress.file_name || "传输文件",
      peer: progress.direction === "receive" ? "正在接收" : "正在发送",
      status: progress.status,
      progress: clampProgress(progress.progress),
      speed: formatSpeed(progress.speed_bps),
    });
  }

  render();
});

render();
refreshDiscovery();
loadReceiveDir().then(render);
setInterval(refreshDiscovery, 2000);
