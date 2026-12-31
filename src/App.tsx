import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { KeyboardEvent as ReactKeyboardEvent, MouseEvent } from "react";
import type Hls from "hls.js";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { open as openFileDialog } from "@tauri-apps/plugin-dialog";
import { openPath, openUrl } from "@tauri-apps/plugin-opener";

import {
  addLinks,
  addOnboardingExamples,
  addToBoard,
  createBoard,
  createVirtualClip,
  captureVideoFrame,
  captureRenderedVideoFrame,
  deleteAssets,
  deleteBoard,
  downloadAssets,
  importPaths,
  relinkLocalAsset,
  openLocalSource,
  showInFolder,
  libraryRoot,
  listAssets,
  listBoardAssets,
  listBoards,
  listDismissed,
  moveToBoard,
  undismiss,
  playbackUrl,
  blobUrl,
  removeFromBoard,
  renameBoard,
  reorderBoards,
  renderVideoClip,
  searchAssets,
  setNote,
  syncFromX,
  thumbUrl,
  clearXSession,
  saveXSession,
  xFolders,
  xDownloadsFolder,
  xStatus,
  xVideoQualities,
  openboardStatus, openOpenboard, openboardBoards, pairOpenboard, disconnectOpenboard, sendToOpenboard, takeShowRequest,
} from "./api";
import type { OpenboardStatus, OpenboardBoard } from "./api";
import type {
  Asset,
  Board,
  Dismissed,
  DownloadReport,
  FailedImport,
  ImportReport,
  SyncKinds,
  XStatus,
  XVideoQuality,
} from "./types";
import burrowMark from "../src-tauri/icons/128x128.png";
import { BoardList } from "./BoardList";
import { DialogHeader, Icon, Modal, Popover } from "./ui";
import { Onboarding, FeatureHint } from "./GettingStarted";
import { useOnboarding } from "./onboarding";
import "./App.css";

type CaptureBoard = Pick<Board, "id" | "name">;
type CapturePlacement = { board: CaptureBoard; added: number; ids: number[]; pending: boolean };

interface Notice {
  imported: number;
  duplicates: number;
  failed: FailedImport[];
  deleted?: number;
  bytesFreed?: number;
  /** Present when the notice came from an X sync rather than a drop. */
  syncedFrom?: string;
  images?: number;
  videos?: number;
  /** Present when the notice came from downloading linked references. */
  downloaded?: number;
  bytesWritten?: number;
  deduplicated?: number;
  /** Skipped because they were deleted from the library before. */
  dismissed?: number;
  /**
   * Why a sync stopped, and whether asking for more would return more.
   *
   * A count on its own cannot tell those two apart, and reading "38 imported"
   * as "that is all there was" when it was really "that is all you asked for"
   * is exactly what makes a working sync feel like it is losing things.
   */
  stoppedBecause?: string;
  moreAvailable?: boolean;
  scanned?: string;
  /** Present when a video frame was saved into the library. */
  captured?: string;
  /** Present when a virtual or rendered video clip was created. */
  clipped?: string;
  capture?: { kind: "files" | "links"; board: CapturePlacement | null; retryLinks?: string[] };
  filing?: { action: "add" | "move" | "remove"; count: number; board: CaptureBoard };
  /** Present when source links were copied to the clipboard. */
  copied?: { links: number; references: number; withoutLink: number };
}

/** Anything that looks like a link the app could resolve. */
const URL_PATTERN = /^https?:\/\/\S+$/i;

/**
 * Pulls URLs out of pasted text.
 *
 * Split on whitespace rather than taking the whole string: copying a link out
 * of a page routinely drags along surrounding text, and pasting several at once
 * is the fastest way to add a batch.
 */
function urlsIn(text: string): string[] {
  return text
    .split(/\s+/)
    .map((s) => s.replace(/[),.]+$/, "").trim())
    .filter((s) => URL_PATTERN.test(s));
}

async function placeCapture(report: ImportReport, board: CaptureBoard | null): Promise<CapturePlacement | null> {
  if (!board) return null;
  const ids = [...new Set([...report.imported.map((asset) => asset.id), ...(report.reusedAssetIds ?? [])])];
  if (ids.length === 0) return { board, ids, added: 0, pending: false };
  try {
    return { board, ids, added: await addToBoard(board.id, ids), pending: false };
  } catch {
    // The import already succeeded. Keep the original IDs so retrying only
    // files the saved references, without fetching or copying them again.
    return { board, ids, added: 0, pending: true };
  }
}

/**
 * The pages these references came from, ready to send to someone.
 *
 * Files added from this computer have no page to point at, so they are counted
 * rather than listed.
 */
function sourceLinks(assets: Asset[]): { links: string[]; withoutLink: number } {
  const links = new Set<string>();
  let withoutLink = 0;
  for (const asset of assets) {
    const url = asset.sourceUrl ?? asset.remoteUrl;
    if (!url) withoutLink += 1;
    // Everything saved from one Behance project opens the same page.
    else links.add(sourceLabel(url) === "Behance" ? url.replace(/#.*$/, "") : url);
  }
  return { links: [...links], withoutLink };
}

function sourceLabel(value: string | null): string | null {
  if (!value) return null;
  try {
    const host = new URL(value).hostname.replace(/^www\./, "");
    if (["youtube.com", "m.youtube.com", "music.youtube.com", "youtu.be"].includes(host)) {
      return "YouTube";
    }
    if (host === "open.spotify.com" || host === "spotify.link") return "Spotify";
    if (host === "music.apple.com") return "Apple Music";
    if (host === "instagram.com" || host === "m.instagram.com") return "Instagram";
    if (host === "vimeo.com" || host === "player.vimeo.com") return "Vimeo";
    if (host === "behance.net") return "Behance";
    if (["x.com", "twitter.com", "mobile.x.com", "mobile.twitter.com"].includes(host)) {
      return "X";
    }
    return "Source";
  } catch {
    return null;
  }
}

function isMusicSource(value: string | null): boolean {
  const label = sourceLabel(value);
  return label === "YouTube" || label === "Spotify" || label === "Apple Music";
}

function adaptiveVimeo(asset: Asset | null): boolean {
  if (!asset || asset.state !== "linked" || sourceLabel(asset.sourceUrl) !== "Vimeo") return false;
  if (asset.adaptiveStream) return true;
  try { return new URL(asset.remoteUrl ?? "").pathname.endsWith(".m3u8"); } catch { return false; }
}

/** Batch sizes offered next to the Sync button.
 *
 *  These are presets, not the limit — the box beside them takes any number, and
 *  0 means everything. A fixed menu is what made a large bookmark collection
 *  feel permanently truncated: measured against the real account, the timeline
 *  holds ~1500 media items, so a menu topping out at 100 could never reach most
 *  of it.
 *
 *  Cost differs enormously by mode. Linking fetches one poster per item and is
 *  quick; downloading measured ~26s per video end to end, so a few hundred
 *  videos is hours. That is why link-only is the default. */
const SYNC_BATCH_OPTIONS = [10, 25, 50, 100, 250, 500] as const;
const DEFAULT_SYNC_BATCH = 25;
/** Matches MAX_SYNC_LIMIT in commands.rs; keep the two in step. */
const MAX_SYNC_BATCH = 5000;
/** Load the full supported library so a client-side sort is not just sorting
 *  the newest page and quietly omitting older saves. */
const VIEW_LIMIT = MAX_SYNC_BATCH;

/**
 * Recording-only mode. It never reads or writes X credentials and is inert in
 * normal builds. Local paths supplied by the demo launcher are still imported
 * through Burrow's real ingestion pipeline so the resulting library is honest.
 */
const DEMO_MODE = import.meta.env.VITE_BURROW_DEMO === "1";
const DEMO_X_PATHS = (import.meta.env.VITE_BURROW_DEMO_X_PATHS ?? "")
  .split(/[|;]/)
  .map((path: string) => path.trim())
  .filter(Boolean);
const DEMO_IMPORT_PATHS = (import.meta.env.VITE_BURROW_DEMO_IMPORT_PATHS ?? "")
  // PowerShell treats semicolons naturally in environment values; accept both
  // separators so the demo picker remains portable across launch methods.
  .split(/[|;]/)
  .map((path: string) => path.trim())
  .filter(Boolean);

/** OkLab search radius. See DEFAULT_COLOR_TOLERANCE in commands.rs for how
 *  this number was picked; keep the two in step. */
const COLOR_TOLERANCE = 0.05;

function normalizedColorQuery(value: string | null): string | null {
  const query = value?.trim();
  if (!query?.startsWith("#")) return null;
  const digits = query.slice(1);
  if (!/^(?:[0-9a-f]{3}|[0-9a-f]{6})$/i.test(digits)) return null;
  return `#${digits.toLowerCase()}`;
}

async function renderedFramePng(video: HTMLVideoElement): Promise<number[]> {
  if (video.readyState < HTMLMediaElement.HAVE_CURRENT_DATA || !video.videoWidth || !video.videoHeight) {
    throw new Error("The video frame is not ready yet. Press play, then try again.");
  }
  const canvas = document.createElement("canvas");
  canvas.width = video.videoWidth;
  canvas.height = video.videoHeight;
  const context = canvas.getContext("2d");
  if (!context) throw new Error("Burrow could not create a snapshot canvas.");
  context.drawImage(video, 0, 0, canvas.width, canvas.height);
  const blob = await new Promise<Blob>((resolve, reject) => {
    try {
      canvas.toBlob(
        (value) => (value ? resolve(value) : reject(new Error("The video frame could not be encoded."))),
        "image/png",
      );
    } catch {
      reject(new Error("The video source did not allow its frame to be captured."));
    }
  });
  return Array.from(new Uint8Array(await blob.arrayBuffer()));
}

function formatBytes(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(0)} KB`;
  return `${(n / (1024 * 1024)).toFixed(1)} MB`;
}

function formatDuration(ms: number): string {
  const total = Math.round(ms / 1000);
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  const pad = (n: number) => String(n).padStart(2, "0");
  return h > 0 ? `${h}:${pad(m)}:${pad(s)}` : `${m}:${pad(s)}`;
}

function formatFrameTime(ms: number): string {
  const safe = Math.max(0, Math.round(ms));
  const totalSeconds = Math.floor(safe / 1000);
  const minutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds % 60;
  const millis = safe % 1000;
  return `${minutes}:${String(seconds).padStart(2, "0")}.${String(millis).padStart(3, "0")}`;
}

type SortKey = "added" | "name" | "posted" | "xSaved" | "kind" | "size" | "duration";
type SortDirection = "asc" | "desc";
type SourceFilter = "all" | "local" | "x" | "links";
type MediaFilter = "all" | "image" | "video";
type Theme = "light" | "dark";
type ViewLayout = "grid" | "list";
type BoardDialog = { kind: "create"; assetIds: number[] } | { kind: "rename"; board: Board };
type BoardPicker = { assetIds: number[]; from: CaptureBoard | null };
type Confirmation = {
  title: string;
  detail: string;
  extra?: string;
  action: string;
  danger?: boolean;
  run: () => Promise<void>;
};

const SORT_OPTIONS: { key: SortKey; label: string; short: string }[] = [
  { key: "added", label: "Date added to Burrow", short: "Date added" },
  { key: "name", label: "Name", short: "Name" },
  { key: "posted", label: "Date posted on X", short: "Posted on X" },
  { key: "xSaved", label: "X bookmark order", short: "X bookmark order" },
  { key: "kind", label: "Media type", short: "Media type" },
  { key: "size", label: "File size", short: "File size" },
  { key: "duration", label: "Video duration", short: "Duration" },
];

const SOURCE_LABELS: Record<SourceFilter, string> = { all: "All sources", local: "My files", x: "From X", links: "Other links" };
const MEDIA_LABELS: Record<MediaFilter, string> = { all: "All media", image: "Images", video: "Videos" };

const NAME_COLLATOR = new Intl.Collator(undefined, {
  numeric: true,
  sensitivity: "base",
});

const SOURCE_DATE = new Intl.DateTimeFormat(undefined, { month: "short", day: "numeric", year: "numeric" });
const IMPORT_DATE = new Intl.DateTimeFormat(undefined, {
  month: "short", day: "numeric", year: "numeric", hour: "numeric", minute: "2-digit",
});

/** Compare decimal strings without losing precision in JavaScript numbers. */
function compareDecimalStrings(a: string, b: string): number {
  if (!/^\d+$/.test(a) || !/^\d+$/.test(b)) return NAME_COLLATOR.compare(a, b);
  const left = a.replace(/^0+/, "") || "0";
  const right = b.replace(/^0+/, "") || "0";
  return left.length === right.length
    ? left.localeCompare(right)
    : left.length - right.length;
}

function defaultDirection(key: SortKey): SortDirection {
  return key === "name" || key === "kind" ? "asc" : "desc";
}

function directionLabel(key: SortKey, direction: SortDirection): string {
  if (key === "name" || key === "kind") return direction === "asc" ? "A–Z" : "Z–A";
  if (key === "size") return direction === "asc" ? "Smallest first" : "Largest first";
  if (key === "duration") return direction === "asc" ? "Shortest first" : "Longest first";
  if (key === "xSaved") return direction === "asc" ? "Earlier saves first" : "Recent saves first";
  if (key === "posted") return direction === "asc" ? "Oldest posts first" : "Newest posts first";
  return direction === "asc" ? "Oldest added first" : "Newest added first";
}

function formatSourceDate(value: string): string {
  // Legacy rows contain YYYY-MM-DD; newer X syncs preserve the exact time.
  // Noon keeps the legacy form from shifting back a day in western timezones.
  const date = new Date(value.includes("T") ? value : `${value}T12:00:00`);
  return Number.isNaN(date.getTime())
    ? value
    : (value.includes("T") ? IMPORT_DATE : SOURCE_DATE).format(date);
}

function mediaAvailability(asset: Asset): string {
  if (asset.localPath) return asset.sourceAvailable ? "On drive" : "File missing";
  return asset.state === "linked" ? "Online" : "Available offline";
}

function formatImportedDate(value: number, compact = false): string {
  // v9 stores microseconds. Accept older second/millisecond values as well so
  // an open view stays readable while its database migration completes.
  const milliseconds =
    value >= 100_000_000_000_000
      ? value / 1000
      : value >= 100_000_000_000
        ? value
        : value * 1000;
  const date = new Date(milliseconds);
  return Number.isNaN(date.getTime())
    ? "Unknown"
    : (compact ? SOURCE_DATE : IMPORT_DATE).format(date);
}

function sourceGroup(asset: Asset): Exclude<SourceFilter, "all"> {
  if (!asset.sourceUrl && !asset.remoteUrl) return "local";
  return sourceLabel(asset.sourceUrl) === "X" ? "x" : "links";
}

function originalPathLabel(value: string) {
  const prefix = "\\\\?\\";
  if (value.startsWith(prefix + "UNC\\")) return "\\\\" + value.slice(8);
  return value.startsWith(prefix) ? value.slice(4) : value;
}

type GalleryProps = {
  assets: Asset[];
  selected: Set<number>;
  downloading: Set<number>;
  layout: ViewLayout;
  sortKey: SortKey;
  onOpen: (event: MouseEvent, asset: Asset) => void;
  onSelect: (event: MouseEvent | ReactKeyboardEvent, id: number, fromId?: number) => void;
  onSelectAll: () => void;
  onNote: (asset: Asset) => void;
  onDownload: (ids: number[]) => void;
  onColour: (hex: string) => void;
};

// Playback time and dialog keystrokes change often. Keep the reference sheet
// out of those renders, even when hundreds of cards are visible in the library.
const LibraryGallery = memo(function LibraryGallery({ assets, selected, downloading, layout, sortKey, onOpen, onSelect, onSelectAll, onNote, onDownload, onColour }: GalleryProps) {
  const gallery = useRef<HTMLElement>(null);
  const [focusedId, setFocusedId] = useState<number | null>(null);
  const firstId = assets[0]?.id;
  const currentId = assets.some((asset) => asset.id === focusedId) ? focusedId : firstId;
  const focusReference = (event: ReactKeyboardEvent<HTMLButtonElement>, index: number) => {
    const asset = assets[index];
    if ((event.ctrlKey || event.metaKey) && event.key === " ") {
      event.preventDefault();
      onSelect(event, asset.id);
      return;
    }
    if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "a") {
      event.preventDefault();
      onSelectAll();
      return;
    }
    let nextIndex: number;
    switch (event.key) {
      case "ArrowLeft": nextIndex = index - 1; break;
      case "ArrowRight": nextIndex = index + 1; break;
      case "ArrowUp":
      case "ArrowDown": {
        const columns = gallery.current ? getComputedStyle(gallery.current).gridTemplateColumns.split(" ").length : 1;
        nextIndex = index + (event.key === "ArrowUp" ? -columns : columns);
        break;
      }
      case "Home": nextIndex = 0; break;
      case "End": nextIndex = assets.length - 1; break;
      default: return;
    }
    event.preventDefault();
    const next = assets[Math.max(0, Math.min(assets.length - 1, nextIndex))];
    if (next.id === asset.id) return;
    if (event.shiftKey) onSelect(event, next.id, asset.id);
    const target = gallery.current?.querySelector<HTMLButtonElement>(`[data-preview-id="${next.id}"]`);
    target?.focus({ preventScroll: true });
    target?.closest(".tile")?.scrollIntoView({ block: "nearest" });
  };

  return (
    <section ref={gallery} className={`grid${layout === "list" ? " grid--list" : ""}`} aria-label="References">
      {assets.map((asset, index) => {
        const name = asset.originalName ?? asset.hash.slice(0, 12);
        const source = sourceLabel(asset.sourceUrl);
        const isVideo = asset.kind === "video";
        const isLinked = asset.state === "linked";
        const isClip = asset.clipSourceAssetId !== null;
        const artwork = isMusicSource(asset.sourceUrl);
        const checked = selected.has(asset.id);
        const inTabOrder = currentId === asset.id;
        const availability = mediaAvailability(asset);
        const date = sortKey === "posted" && asset.postedAt ? `Posted ${formatSourceDate(asset.postedAt)}`
          : sortKey === "added" ? `Added ${formatImportedDate(asset.importedAt, layout === "grid")}` : null;
        return (
          <figure className={`tile${checked ? " tile--selected" : ""}`} key={asset.id}>
            <div className="tile__visual">
              <div className="tile__media">
                <button className="tile__preview" type="button" data-preview-id={asset.id} tabIndex={inTabOrder ? 0 : -1}
                  onFocus={() => setFocusedId(asset.id)} onKeyDown={(event) => focusReference(event, index)}
                  onClick={(event) => onOpen(event, asset)} aria-keyshortcuts="Control+Space Control+A"
                  title={`${isVideo ? "Play" : "View"} ${name}`} aria-label={`${isVideo ? "Play" : "View"} ${name}`}>
                  <img src={thumbUrl(asset)} alt="" loading="lazy" decoding="async" draggable={false} />
                  {isVideo && <span className="tile__duration"><Icon name="play" size={13} />
                    {asset.durationMs !== null ? formatDuration(asset.durationMs) : "Video"}</span>}
                </button>
                <button type="button" className="tile__select" tabIndex={-1} aria-pressed={checked}
                  aria-label={`${checked ? "Deselect" : "Select"} ${name}`} title={checked ? "Deselect" : "Select (Shift-click for a range)"}
                  onClick={(event) => onSelect(event, asset.id)}>
                  {checked && <Icon name="check" size={15} />}
                </button>
                {isClip && <span className="tile__clipBadge"><Icon name="scissors" size={12} /> Clip</span>}
              </div>
              {asset.swatches.length > 0 && <div className="palette" role="group" aria-label="Reference colours">
                {asset.swatches.map((swatch, i) => (
                  <button type="button" key={i} tabIndex={-1} className="palette__swatch" style={{ background: swatch.hex, flexGrow: swatch.weight }}
                    title={`Find similar colours: ${swatch.hex}`} aria-label={`Find references with colour ${swatch.hex}`}
                    onClick={() => onColour(swatch.hex)} />
                ))}
              </div>}
            </div>
            <figcaption className="tile__meta">
              <div className="tile__text">
                <button type="button" tabIndex={-1} className="tile__name" title={name} onClick={(event) => onOpen(event, asset)}>{name}</button>
                <div className="tile__details">
                  {source && <span className="tile__origin">{source}</span>}
                  <span className={availability === "File missing" ? "tile__unavailable" : "tile__state"}>
                    {isLinked && <Icon name="cloud" size={13} />}{availability}
                  </span>
                  {layout === "list" && asset.width > 0 && asset.height > 0 && <span>{asset.width} × {asset.height}</span>}
                  {layout === "list" && asset.bytes > 0 && <span>{formatBytes(asset.bytes)}</span>}
                </div>
              </div>
                {date && <span className="tile__date" title={sortKey === "added" ? formatImportedDate(asset.importedAt) : date}>{date}</span>}
              <div className="tile__actions">
                {isLinked && !isClip && (
                  <button type="button" tabIndex={-1} className="iconButton tile__download" disabled={downloading.size > 0}
                    title={artwork ? "Save cover artwork" : "Download for offline use"}
                    aria-label={`${artwork ? "Save artwork for" : "Download"} ${name}`} onClick={() => onDownload([asset.id])}>
                    {downloading.has(asset.id) ? <span className="spinner" /> : <Icon name="download" size={16} />}
                  </button>
                )}
                <button type="button" tabIndex={inTabOrder ? 0 : -1} className={`iconButton${asset.note ? " tile__note--has" : ""}`}
                  aria-label={`Details for ${name}`}
                  title="Details and note" onClick={() => onNote(asset)}>
                  <Icon name="note" size={16} />
                </button>
              </div>
            </figcaption>
          </figure>
        );
      })}
    </section>
  );
});

export default function App() {
  const [assets, setAssets] = useState<Asset[]>([]);
  const [boards, setBoards] = useState<Board[]>([]);
  const [loading, setLoading] = useState(true);
  const [searching, setSearching] = useState(false);
  const [dragging, setDragging] = useState(false);
  const [importingCount, setImportingCount] = useState<number | null>(null);
  const [notice, setNotice] = useState<Notice | null>(null);
  const [linksCopied, setLinksCopied] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [root, setRoot] = useState("");
  const [viewing, setViewing] = useState<Asset | null>(null);
  const [locatingFile, setLocatingFile] = useState(false);
  const [viewerFullscreen, setViewerFullscreen] = useState(false);
  const viewerFrame = useRef<HTMLDivElement | null>(null);
  const viewerVideo = useRef<HTMLVideoElement | null>(null);
  /** Whether references were already deleted since the viewer opened. */
  const deletedInViewer = useRef(false);
  const [capturingFrame, setCapturingFrame] = useState(false);
  const [playbackFailed, setPlaybackFailed] = useState(false);
  const [videoQualities, setVideoQualities] = useState<XVideoQuality[]>([]);
  const [videoQualityUrl, setVideoQualityUrl] = useState<string | null>(null);
  const [qualitiesLoading, setQualitiesLoading] = useState(false);
  const [qualityError, setQualityError] = useState<string | null>(null);
  const vimeoPlayer = useRef<Hls | null>(null);
  const [vimeoLevels, setVimeoLevels] = useState<{ index: number; label: string }[]>([]);
  const [vimeoLevel, setVimeoLevel] = useState(-1);
  const [clipOpen, setClipOpen] = useState(false);
  const [clipStartMs, setClipStartMs] = useState(0);
  const [clipEndMs, setClipEndMs] = useState(0);
  const [clipName, setClipName] = useState("");
  const [clipPrecise, setClipPrecise] = useState(true);
  const [clipPreviewing, setClipPreviewing] = useState(false);
  const [creatingClip, setCreatingClip] = useState(false);
  const [viewerDurationMs, setViewerDurationMs] = useState(0);
  const [viewerPositionMs, setViewerPositionMs] = useState(0);
  const frameDurationSeconds = useRef(1 / 30);
  const lastVideoFrame = useRef<{ mediaTime: number; presentedFrames: number } | null>(null);
  const videoFrameCallback = useRef<number | null>(null);
  const [syncing, setSyncing] = useState(false);
  const [syncBatch, setSyncBatch] = useState<number>(DEFAULT_SYNC_BATCH);
  const [syncOpen, setSyncOpen] = useState(false);
  const [syncKinds, setSyncKinds] = useState<SyncKinds>("all");
  /** "" means every bookmark, not a folder. */
  const [syncFolder, setSyncFolder] = useState("");
  const [syncFrom, setSyncFrom] = useState("");
  const [syncTo, setSyncTo] = useState("");
  const [folders, setFolders] = useState<string[]>([]);
  const [foldersLoading, setFoldersLoading] = useState(false);
  const [foldersError, setFoldersError] = useState<string | null>(null);
  const [connectOpen, setConnectOpen] = useState(false);
  const [xState, setXState] = useState<XStatus | null>(null);
  const [xChecking, setXChecking] = useState(false);
  const [authTokenInput, setAuthTokenInput] = useState("");
  const [ct0Input, setCt0Input] = useState("");
  const [connectError, setConnectError] = useState<string | null>(null);
  const [syncError, setSyncError] = useState<string | null>(null);
  const [linkOpen, setLinkOpen] = useState(false);
  const [linkError, setLinkError] = useState<string | null>(null);
  const [linkBoardId, setLinkBoardId] = useState<number | null>(null);
  const [linkFailures, setLinkFailures] = useState<FailedImport[]>([]);
  const linkSession = useRef(0);
  const [shortcutsOpen, setShortcutsOpen] = useState(false);
  const [openboardTargets, setOpenboardTargets] = useState<number[] | null>(null);
  const [openboardConnection, setOpenboardConnection] = useState<OpenboardStatus | null>(null);
  const [openboardList, setOpenboardList] = useState<OpenboardBoard[]>([]);
  const [openboardChoice, setOpenboardChoice] = useState("");
  const [openboardCode, setOpenboardCode] = useState("");
  const [openboardNewCode, setOpenboardNewCode] = useState(false);
  const [openboardPort, setOpenboardPort] = useState(47831);
  const [openboardCopy, setOpenboardCopy] = useState(false);
  const [openboardBusy, setOpenboardBusy] = useState(false);
  const [openboardError, setOpenboardError] = useState<string | null>(null);
  const [openboardMessage, setOpenboardMessage] = useState<string | null>(null);
  const [boardDialog, setBoardDialog] = useState<BoardDialog | null>(null);
  const [boardPicker, setBoardPicker] = useState<BoardPicker | null>(null);
  const [boardPickerQuery, setBoardPickerQuery] = useState("");
  const [boardPickerBusy, setBoardPickerBusy] = useState(false);
  const [boardPickerError, setBoardPickerError] = useState<string | null>(null);
  const [boardName, setBoardName] = useState("");
  const [boardBusy, setBoardBusy] = useState(false);
  const [boardError, setBoardError] = useState<string | null>(null);
  const [confirmation, setConfirmation] = useState<Confirmation | null>(null);
  const [viewerMessage, setViewerMessage] = useState<string | null>(null);
  const searchInput = useRef<HTMLInputElement>(null);
  const assetRequest = useRef(0);
  const addingLinkRequest = useRef(false);
  const importingRequest = useRef(false);
  const [filingCapture, setFilingCapture] = useState(false);

  /** null = the whole library. */
  const [activeBoardId, setActiveBoardId] = useState<number | null>(null);
  const [selected, setSelected] = useState<Set<number>>(new Set());
  const [linkInput, setLinkInput] = useState("");
  /** Reference whose note is open for editing, and the draft text. */
  const [editingNote, setEditingNote] = useState<Asset | null>(null);
  const [noteDraft, setNoteDraft] = useState("");
  const [noteSaving, setNoteSaving] = useState(false);
  const [noteError, setNoteError] = useState<string | null>(null);
  const [searchQuery, setSearchQuery] = useState("");
  const [searchFilter, setSearchFilter] = useState<string | null>(null);
  const [addingLinks, setAddingLinks] = useState(false);
  const [syncDownload, setSyncDownload] = useState(false);
  /** Viewing the tombstone list rather than any set of references. */
  const [showDismissed, setShowDismissed] = useState(false);
  const [dismissed, setDismissed] = useState<Dismissed[]>([]);
  /** Ids currently being fetched, so their tiles can show it. */
  const [downloading, setDownloading] = useState<Set<number>>(new Set());
  const [sortKey, setSortKey] = useState<SortKey>("added");
  const [sortDirection, setSortDirection] = useState<SortDirection>("desc");
  const [sourceFilter, setSourceFilter] = useState<SourceFilter>("all");
  const [mediaFilter, setMediaFilter] = useState<MediaFilter>("all");
  const [theme, setTheme] = useState<Theme>(() =>
    window.localStorage.getItem("burrow-theme") === "dark" ? "dark" : "light",
  );
  const [viewLayout, setViewLayout] = useState<ViewLayout>(() =>
    window.localStorage.getItem("burrow-library-layout") === "list" ? "list" : "grid",
  );
  const selectionAnchor = useRef<number | null>(null);
  const { status: onboarding, error: onboardingError, busy: onboardingBusy,
    refresh: refreshOnboarding, act: onboardingAction, dismissTip, canShowTip } = useOnboarding(!DEMO_MODE);
  const welcomeOpen = onboarding?.progress.mode === "welcome";
  const boardProgress = boards.map(board => `${board.id}:${board.itemCount}`).join(",");
  useEffect(() => {
    if (onboarding?.progress.mode === "active") void refreshOnboarding();
  }, [assets.length, boardProgress, onboarding?.progress.mode, refreshOnboarding]);
  useEffect(() => {
    if (viewing && onboarding?.progress.mode === "active" && !onboarding.progress.viewedReference) {
      void onboardingAction({ type: "viewed" });
    }
  }, [viewing?.id, onboarding?.progress.mode, onboarding?.progress.viewedReference, onboardingAction]);

  const activeBoard = useMemo(
    () => boards.find((b) => b.id === activeBoardId) ?? null,
    [boards, activeBoardId],
  );
  const captureBoard = showDismissed ? null : activeBoard;
  const captureDestination = useRef<CaptureBoard | null>(null);
  const listScope = useRef({ boardId: activeBoardId, query: searchFilter });
  useLayoutEffect(() => { captureDestination.current = captureBoard; }, [captureBoard]);
  useLayoutEffect(() => {
    listScope.current = { boardId: activeBoardId, query: searchFilter };
    // An older request must not commit between this render and the next fetch.
    assetRequest.current += 1;
  }, [activeBoardId, searchFilter]);

  const sortedAssets = useMemo(() => {
    const value = (asset: Asset): string | number | null => {
      switch (sortKey) {
        case "name":
          return asset.originalName ?? asset.hash;
        case "posted":
          return asset.postedAt;
        case "xSaved":
          return asset.xBookmarkSortIndex;
        case "kind":
          return `${asset.kind} ${asset.state}`;
        case "size":
          return asset.bytes;
        case "duration":
          return asset.durationMs;
        case "added":
        default:
          return asset.importedAt;
      }
    };

    const visible = assets.filter((asset) =>
      (sourceFilter === "all" || sourceGroup(asset) === sourceFilter)
      && (mediaFilter === "all" || asset.kind === mediaFilter));

    return [...visible].sort((left, right) => {
      const a = value(left);
      const b = value(right);
      // Unknown source dates/order and image durations always go last. Flipping
      // direction should not make rows with no value look newest or largest.
      if (a === null && b !== null) return 1;
      if (a !== null && b === null) return -1;
      if (a === null && b === null)
        return sortDirection === "asc" ? left.id - right.id : right.id - left.id;

      let compared: number;
      if (sortKey === "xSaved") {
        compared = compareDecimalStrings(String(a), String(b));
      } else if (typeof a === "number" && typeof b === "number") {
        compared = a - b;
      } else {
        compared = NAME_COLLATOR.compare(String(a), String(b));
      }
      if (compared === 0) {
        // IDs reflect insertion order and make same-batch timestamps stable.
        // Filename was the old fallback, which made date sorts look random.
        compared = left.id - right.id;
      }
      return sortDirection === "asc" ? compared : -compared;
    });
  }, [assets, sortDirection, sortKey, sourceFilter, mediaFilter]);

  useEffect(() => {
    document.documentElement.dataset.theme = theme;
    window.localStorage.setItem("burrow-theme", theme);
  }, [theme]);

  useEffect(() => {
    window.localStorage.setItem("burrow-library-layout", viewLayout);
  }, [viewLayout]);

  const clearSelection = useCallback(() => {
    selectionAnchor.current = null;
    setSelected(new Set());
  }, []);

  const filterSource = (value: SourceFilter) => { setSourceFilter(value); clearSelection(); };
  const filterMedia = (value: MediaFilter) => { setMediaFilter(value); clearSelection(); };
  const clearFilters = () => { setSourceFilter("all"); setMediaFilter("all"); clearSelection(); };

  const applySearch = useCallback((query: string) => {
    const next = query.trim() || null;
    if (next === searchFilter) return;
    setSearching(true);
    setSearchFilter(next);
    clearSelection();
  }, [clearSelection, searchFilter]);

  useEffect(() => {
    if (showDismissed || (searchQuery.trim() || null) === searchFilter) return;
    const timer = window.setTimeout(() => applySearch(searchQuery), 220);
    return () => window.clearTimeout(timer);
  }, [applySearch, searchFilter, searchQuery, showDismissed]);

  useEffect(() => {
    if (welcomeOpen || viewing || linkOpen || connectOpen || syncOpen || boardDialog || boardPicker || confirmation || shortcutsOpen || editingNote || openboardTargets) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "k" && !showDismissed) {
        event.preventDefault();
        searchInput.current?.focus();
        searchInput.current?.select();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [welcomeOpen, viewing, linkOpen, connectOpen, syncOpen, boardDialog, boardPicker, confirmation, shortcutsOpen, editingNote, showDismissed, openboardTargets]);

  useEffect(() => {
    const onFullscreenChange = () =>
      setViewerFullscreen(document.fullscreenElement === viewerFrame.current);
    document.addEventListener("fullscreenchange", onFullscreenChange);
    return () => document.removeEventListener("fullscreenchange", onFullscreenChange);
  }, []);

  useEffect(() => {
    setVideoQualities([]);
    setVideoQualityUrl(null);
    setQualityError(null);
    if (
      !viewing ||
      viewing.kind !== "video" ||
      viewing.state !== "linked" ||
      sourceLabel(viewing.sourceUrl) !== "X"
    ) {
      setQualitiesLoading(false);
      return;
    }

    let cancelled = false;
    setQualitiesLoading(true);
    xVideoQualities(viewing.id)
      .then((qualities) => {
        if (cancelled) return;
        setVideoQualities(qualities);
        const initial =
          qualities.find(
            (quality) => quality.url === (viewing.clipQualityUrl ?? viewing.remoteUrl),
          ) ?? qualities[0];
        setVideoQualityUrl(initial?.url ?? null);
      })
      .catch(() => {
        if (!cancelled) {
          setQualityError("Quality options are unavailable for this post.");
        }
      })
      .finally(() => {
        if (!cancelled) setQualitiesLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [viewing]);

  useEffect(() => {
    setVimeoLevels([]);
    setVimeoLevel(-1);
    const video = viewerVideo.current;
    if (!adaptiveVimeo(viewing) || !video || !viewing) return;
    const url = playbackUrl(viewing);
    if (!url) return;
    let cancelled = false;
    let active: Hls | null = null;
    void import("hls.js").then(({ default: Hls }) => {
      if (cancelled) return;
      if (!Hls.isSupported()) {
        if (video.canPlayType("application/vnd.apple.mpegurl")) video.src = url;
        else setPlaybackFailed(true);
        return;
      }
      const hls = new Hls({ enableWorker: false, maxBufferLength: 20, maxMaxBufferLength: 40,
        backBufferLength: 15, capLevelToPlayerSize: true });
      active = hls;
      vimeoPlayer.current = hls;
      hls.on(Hls.Events.MANIFEST_PARSED, () => {
        setVimeoLevels(hls.levels.map((level, index) => ({ index, label: `${level.height}p` })));
        const cap = hls.levels.reduce((last, level, index) => level.height <= 720 ? index : last, -1);
        if (cap >= 0) hls.autoLevelCapping = cap;
        void video.play().catch(() => {});
      });
      hls.on(Hls.Events.ERROR, (_event, data) => {
        if (data.fatal) setPlaybackFailed(true);
      });
      hls.loadSource(url);
      hls.attachMedia(video);
    }).catch(() => { if (!cancelled) setPlaybackFailed(true); });
    return () => { cancelled = true; active?.destroy(); vimeoPlayer.current = null; };
  }, [viewing]);

  useEffect(() => {
    setViewerMessage(null);
    setClipOpen(false);
    setClipName("");
    setCreatingClip(false);
    setClipPreviewing(false);
    setViewerPositionMs(viewing?.clipStartMs ?? 0);
    setViewerDurationMs(viewing?.durationMs ?? 0);
    setClipStartMs(viewing?.clipStartMs ?? 0);
    setClipEndMs(viewing?.clipEndMs ?? viewing?.durationMs ?? 0);
    frameDurationSeconds.current = 1 / 30;
    lastVideoFrame.current = null;
  }, [viewing?.id]);

  const watchVideoFrames = useCallback((video: HTMLVideoElement) => {
    if (!("requestVideoFrameCallback" in video)) return;
    if (videoFrameCallback.current !== null) {
      video.cancelVideoFrameCallback(videoFrameCallback.current);
    }
    const sample = (_now: number, metadata: VideoFrameCallbackMetadata) => {
      const previous = lastVideoFrame.current;
      if (previous) {
        const frames = metadata.presentedFrames - previous.presentedFrames;
        const elapsed = metadata.mediaTime - previous.mediaTime;
        if (frames > 0 && elapsed > 0) {
          const perFrame = elapsed / frames;
          if (perFrame >= 1 / 240 && perFrame <= 1 / 10) {
            frameDurationSeconds.current = perFrame;
          }
        }
      }
      lastVideoFrame.current = {
        mediaTime: metadata.mediaTime,
        presentedFrames: metadata.presentedFrames,
      };
      videoFrameCallback.current = video.requestVideoFrameCallback(sample);
    };
    videoFrameCallback.current = video.requestVideoFrameCallback(sample);
  }, []);

  useEffect(() => {
    const video = viewerVideo.current;
    return () => {
      if (video && videoFrameCallback.current !== null) {
        video.cancelVideoFrameCallback(videoFrameCallback.current);
      }
    };
  }, [viewing?.id]);

  const refreshBoards = useCallback(async () => {
    try {
      setBoards(await listBoards());
    } catch (e) {
      setError(String(e));
    }
  }, []);

  const refresh = useCallback(async () => {
    const { boardId, query } = listScope.current;
    const request = ++assetRequest.current;
    try {
      let next: Asset[];
      if (boardId !== null) {
        if (query) {
          const [items, matches] = await Promise.all([
            listBoardAssets(boardId, VIEW_LIMIT, 0),
            searchAssets(query, COLOR_TOLERANCE, VIEW_LIMIT),
          ]);
          const ids = new Set(matches.map((asset) => asset.id));
          next = items.filter((asset) => ids.has(asset.id));
        } else {
          next = await listBoardAssets(boardId, VIEW_LIMIT, 0);
        }
      } else if (query) {
        next = await searchAssets(query, COLOR_TOLERANCE, VIEW_LIMIT);
      } else {
        next = await listAssets(VIEW_LIMIT, 0);
      }
      if (request === assetRequest.current) {
        setAssets(next);
        setSelected((current) => {
          if (current.size === 0) return current;
          const ids = new Set(next.map((asset) => asset.id));
          const visible = new Set([...current].filter((id) => ids.has(id)));
          return visible.size === current.size ? current : visible;
        });
        if (selectionAnchor.current !== null && !next.some((asset) => asset.id === selectionAnchor.current)) {
          selectionAnchor.current = null;
        }
      }
    } catch (e) {
      if (request === assetRequest.current) setError(String(e));
    } finally {
      if (request === assetRequest.current) { setLoading(false); setSearching(false); }
    }
  }, []);

  useEffect(() => {
    void refresh();
  }, [activeBoardId, searchFilter, refresh]);

  useEffect(() => {
    void refreshBoards();
    libraryRoot()
      .then(setRoot)
      .catch(() => {});
    if (DEMO_MODE) {
      setXState({
        connected: false,
        hasSession: false,
        detail: "Demo account ready to connect",
      });
      return;
    }
    // One authenticated call at startup so the Sync button can say whether it
    // will actually work before the user presses it.
    setXChecking(true);
    xStatus()
      .then(setXState)
      .catch(() => {})
      .finally(() => setXChecking(false));
  }, [refreshBoards]);

  const connectX = async () => {
    setXChecking(true);
    setConnectError(null);
    try {
      if (DEMO_MODE) {
        await new Promise((resolve) => window.setTimeout(resolve, 900));
        setXState({
          connected: true,
          hasSession: true,
          detail: "@a16z-demo · mock connection",
        });
        setConnectOpen(false);
        return;
      }
      const status = await saveXSession(authTokenInput, ct0Input);
      setXState(status);
      if (status.connected) {
        // Only clear the fields on success; keeping them on failure lets the
        // user fix one value rather than re-paste both.
        setAuthTokenInput("");
        setCt0Input("");
        setConnectOpen(false);
      }
    } catch (e) {
      setConnectError(String(e));
    } finally {
      setXChecking(false);
    }
  };

  const disconnectX = async () => {
    try {
      if (DEMO_MODE) {
        setXState({
          connected: false,
          hasSession: false,
          detail: "Demo account ready to connect",
        });
        setFolders([]);
        return;
      }
      setXState(await clearXSession());
      setFolders([]);
    } catch (e) {
      setConnectError(String(e));
    }
  };

  const returnToLibrary = useCallback(() => {
    setShowDismissed(false);
    setActiveBoardId(null);
    setSearchFilter(null);
    setSearchQuery("");
    setSourceFilter("all");
    setMediaFilter("all");
    clearSelection();
    window.scrollTo(0, 0);
  }, [clearSelection]);

  const runImport = useCallback(
    async (paths: string[], board: CaptureBoard | null) => {
      if (paths.length === 0) return;
      if (importingRequest.current) {
        setError("A file import is still running. Add these files again when it finishes.");
        return;
      }
      importingRequest.current = true;
      setImportingCount(paths.length);
      setNotice(null);
      setError(null);
      try {
        const report = await importPaths(paths);
        setNotice({
          imported: report.imported.length,
          duplicates: report.duplicates,
          failed: report.failed,
          capture: { kind: "files", board: await placeCapture(report, board) },
        });
        await refresh();
        await refreshBoards();
      } catch (e) {
        setError(String(e));
      } finally {
        importingRequest.current = false;
        setImportingCount(null);
      }
    },
    [refresh, refreshBoards],
  );

  const locateOriginal = async (asset: Asset) => {
    if (locatingFile) return;
    setLocatingFile(true);
    try {
      const chosen = await openFileDialog({
        title: "Locate original file",
        multiple: false,
        directory: false,
        filters: [{ name: "Original media", extensions: [asset.ext] }],
      });
      if (!chosen || Array.isArray(chosen)) return;
      const updated = await relinkLocalAsset(asset.id, chosen);
      setAssets((previous) => previous.map((item) => item.id === updated.id ? updated : item));
      setViewing((current) => current?.id === updated.id ? updated : current);
      setPlaybackFailed(false);
      setError(null);
    } catch (error) {
      setError(String(error));
    } finally {
      setLocatingFile(false);
    }
  };

  // Tauri's native drag-drop, not React's onDrop. With dragDropEnabled (the
  // default) Tauri intercepts the OS drop and HTML5 drag events never fire, so
  // a React onDrop handler would silently do nothing.
  //
  // This delivers *file paths*, which covers drops from Explorer. Dragging an
  // image straight out of a browser hands over CF_HTML or FileContents rather
  // than a path and is not covered here -- that needs a native IDropTarget.
  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;

    getCurrentWebview()
      .onDragDropEvent((event) => {
        if (event.payload.type === "over") {
          setDragging(true);
        } else if (event.payload.type === "drop") {
          setDragging(false);
          void runImport(event.payload.paths, captureDestination.current);
        } else {
          setDragging(false);
        }
      })
      .then((fn) => {
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch((e) => setError(String(e)));

    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [runImport]);

  const runAddLinks = useCallback(
    async (urls: string[], board: CaptureBoard | null, session?: number) => {
      if (urls.length === 0) return;
      if (addingLinkRequest.current) {
        setError("A link save is still running. Paste these links again when it finishes.");
        return;
      }
      addingLinkRequest.current = true;
      setAddingLinks(true);
      setError(null);
      setLinkError(null);
      setLinkFailures([]);
      setNotice(null);
      try {
        const report = await addLinks(urls);
        const failedUrls = [...new Set(report.failed.map((failure) => failure.path).filter((path) => URL_PATTERN.test(path)))];
        const placement = await placeCapture(report, board);
        setNotice({
          imported: report.imported.length,
          duplicates: report.duplicates,
          // Without this, pasting a link you deleted earlier reports a bare
          // "0 imported" and looks broken, which is the whole failure mode
          // tombstones were supposed to avoid rather than create.
          dismissed: report.dismissed,
          failed: report.failed,
          capture: { kind: "links", board: placement, retryLinks: failedUrls },
        });
        if (session !== undefined && session === linkSession.current) {
          if (report.failed.length) {
            setLinkInput((failedUrls.length ? failedUrls : urls).join("\n"));
            setLinkFailures(report.failed);
            setLinkError(report.imported.length
              ? `${report.imported.length} saved. Check the remaining links and try again.`
              : "Couldn’t save these links. Check the details and try again.");
          } else {
            setLinkInput("");
            setLinkOpen(false);
          }
        }
        await refresh();
        await refreshBoards();
      } catch (e) {
        if (session !== undefined && session === linkSession.current) {
          setLinkError("Couldn’t save the links. Try again when you’re ready.");
          setLinkFailures([{ path: "", reason: String(e) }]);
        } else {
          setNotice({
            imported: 0, duplicates: 0, failed: [{ path: "", reason: String(e) }],
            capture: { kind: "links", board: board ? { board, ids: [], added: 0, pending: false } : null, retryLinks: urls },
          });
        }
      } finally {
        addingLinkRequest.current = false;
        setAddingLinks(false);
      }
    },
    [refresh, refreshBoards],
  );

  // Paste is the primary way links get in. Dragging a link cannot be caught:
  // Tauri's dragDropEnabled (which the file drop above depends on) makes
  // WebView2 hand OS drops to Rust as file paths and suppresses the DOM drop
  // event, and a dragged URL carries no paths — so it arrives as an empty list
  // with nothing to read. Turning that off to catch URL drags would break file
  // drops, which is the worse trade.
  useEffect(() => {
    const onPaste = (e: ClipboardEvent) => {
      if (welcomeOpen || viewing || linkOpen || connectOpen || syncOpen || boardDialog || boardPicker || confirmation || shortcutsOpen || editingNote || openboardTargets) return;
      const target = e.target as HTMLElement | null;
      // Never steal a paste aimed at a field — the cookie inputs and the link
      // box itself are all typed into.
      if (
        target &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.isContentEditable)
      ) {
        return;
      }
      const urls = urlsIn(e.clipboardData?.getData("text") ?? "");
      if (urls.length === 0) return;
      e.preventDefault();
      void runAddLinks(urls, captureDestination.current);
    };
    window.addEventListener("paste", onPaste);
    return () => window.removeEventListener("paste", onPaste);
  }, [runAddLinks, welcomeOpen, viewing, linkOpen, connectOpen, syncOpen, boardDialog, boardPicker, confirmation, shortcutsOpen, editingNote, openboardTargets]);

  const runDownload = useCallback(
    async (ids: number[]): Promise<DownloadReport | null> => {
      if (ids.length === 0) return null;
      setDownloading(new Set(ids));
      setError(null);
      setNotice(null);
      try {
        const report = await downloadAssets(ids);
        setNotice({
          imported: 0,
          duplicates: 0,
          failed: report.failed,
          downloaded: report.downloaded.length,
          bytesWritten: report.bytesWritten,
          deduplicated: report.deduplicated,
        });
        await refresh();
        await refreshBoards();
        return report;
      } catch (e) {
        setError(String(e));
        return null;
      } finally {
        setDownloading(new Set());
      }
    },
    [refresh, refreshBoards],
  );

  const pickMedia = useCallback(async () => {
    const board = captureDestination.current;
    if (DEMO_MODE) {
      await runImport(DEMO_IMPORT_PATHS, board);
      return;
    }
    try {
      const selected = await openFileDialog({
        title: board ? `Add files to ${board.name}` : "Add files to Burrow",
        multiple: true,
        directory: false,
        filters: [
          {
            name: "Images and video",
            extensions: [
                  "png",
                  "jpg",
                  "jpeg",
                  "webp",
                  "gif",
                  "avif",
                  "bmp",
                  "tif",
                  "tiff",
                  "mp4",
                  "m4v",
                  "mov",
                  "webm",
                  "mkv",
                ],
          },
        ],
      });
      if (!selected) return;
      const paths = Array.isArray(selected) ? selected : [selected];
      await runImport(paths, board);
    } catch (e) {
      setError(String(e));
    }
  }, [runImport]);

  const downloadAndPlay = useCallback(
    async (asset: Asset) => {
      setPlaybackFailed(false);
      const report = await runDownload([asset.id]);
      if (!report) {
        setPlaybackFailed(true);
        return;
      }

      const local = report.downloaded.find((item) => item.id === asset.id);
      if (local) {
        setViewing(local);
        setPlaybackFailed(false);
        return;
      }

      // A failure remains visible in the download notice; keep this dialog in
      // its actionable state so the user can retry. If the bytes were already
      // held under another row, the backend merged the duplicate and the grid
      // now points at that local copy.
      if (report.deduplicated > 0) setViewing(null);
      else if (report.failed.length > 0) setPlaybackFailed(true);
    },
    [runDownload],
  );

  const openNote = useCallback((asset: Asset) => {
    setEditingNote(asset);
    setNoteDraft(asset.note ?? "");
    setNoteError(null);
  }, []);

  const cancelNote = () => {
    if (noteSaving) return;
    setEditingNote(null);
    setNoteDraft("");
  };

  const saveNote = async (assetId: number) => {
    if (noteSaving) return;
    setNoteSaving(true);
    setNoteError(null);
    try {
      const stored = await setNote(assetId, noteDraft);
      setAssets((prev) =>
        prev.map((a) => (a.id === assetId ? { ...a, note: stored } : a)),
      );
      setEditingNote(null);
      setNoteDraft("");
      if (searchFilter) await refresh();
    } catch {
      setNoteError("Couldn’t save the note. Your edits are still here. Try again.");
    } finally {
      setNoteSaving(false);
    }
  };

  const selectFromPointer = useCallback((event: MouseEvent | ReactKeyboardEvent, id: number, fromId?: number) => {
    event.stopPropagation();
    const additive = event.ctrlKey || event.metaKey;
    const anchor = selectionAnchor.current ?? fromId;

    if (event.shiftKey && anchor !== undefined) {
      const anchorIndex = sortedAssets.findIndex((asset) => asset.id === anchor);
      const clickedIndex = sortedAssets.findIndex((asset) => asset.id === id);
      if (anchorIndex !== -1 && clickedIndex !== -1) {
        selectionAnchor.current = anchor;
        const start = Math.min(anchorIndex, clickedIndex);
        const end = Math.max(anchorIndex, clickedIndex);
        const range = sortedAssets.slice(start, end + 1).map((asset) => asset.id);
        setSelected((previous) => {
          const next = additive ? new Set(previous) : new Set<number>();
          range.forEach((assetId) => next.add(assetId));
          return next;
        });
        return;
      }
    }

    setSelected((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
    selectionAnchor.current = id;
  }, [sortedAssets]);

  const selectVisible = useCallback(() => {
    selectionAnchor.current = sortedAssets[0]?.id ?? null;
    setSelected(new Set(sortedAssets.map((asset) => asset.id)));
  }, [sortedAssets]);

  const openViewer = useCallback((event: MouseEvent, asset: Asset) => {
    if (event.shiftKey || event.ctrlKey || event.metaKey) {
      selectFromPointer(event, asset.id);
      return;
    }
    setError(null);
    setPlaybackFailed(false);
    setViewing(asset);
  }, [selectFromPointer]);

  // Openboard's "Show in Burrow", from the start arguments or while already open.
  useEffect(() => {
    if (DEMO_MODE) return;
    const show = async () => {
      try {
        const request = await takeShowRequest();
        if (!request) return;
        setConfirmation(null);
        setOpenboardTargets(null);
        setShortcutsOpen(false);
        setPlaybackFailed(false);
        setViewing(request.asset);
        setError(request.problem);
      } catch (e) {
        setError(String(e));
      }
    };
    void show();
    const listening = listen("show-reference", () => void show());
    return () => { void listening.then((stop) => stop()); };
  }, []);

  const findColour = useCallback((hex: string) => {
    setSearchQuery(hex);
    applySearch(hex);
    window.scrollTo(0, 0);
  }, [applySearch]);

  const stepViewer = useCallback(
    (direction: -1 | 1) => {
      setError(null);
      setPlaybackFailed(false);
      setViewing((current) => {
        if (!current || sortedAssets.length < 2) return current;
        const index = sortedAssets.findIndex((asset) => asset.id === current.id);
        const next = index === -1
          ? direction === 1 ? 0 : sortedAssets.length - 1
          : (index + direction + sortedAssets.length) % sortedAssets.length;
        return sortedAssets[next];
      });
    },
    [sortedAssets],
  );

  const closeViewer = useCallback(async () => {
    if (document.fullscreenElement === viewerFrame.current) {
      await document.exitFullscreen().catch(() => {});
    }
    deletedInViewer.current = false;
    setViewing(null);
    setPlaybackFailed(false);
  }, []);

  const toggleViewerFullscreen = async () => {
    try {
      if (document.fullscreenElement === viewerFrame.current) {
        await document.exitFullscreen();
      } else {
        await viewerFrame.current?.requestFullscreen();
      }
    } catch {
      setError("Full screen is unavailable in this window.");
    }
  };

  const scrubFrame = useCallback(
    (direction: -1 | 1) => {
      const video = viewerVideo.current;
      if (!video || !viewing || viewing.kind !== "video" || !Number.isFinite(video.currentTime)) {
        return;
      }
      video.pause();
      setClipPreviewing(false);
      const frame = frameDurationSeconds.current;
      const lower = (viewing.clipStartMs ?? 0) / 1000;
      const naturalEnd = Number.isFinite(video.duration) ? video.duration : video.currentTime + frame;
      const upper = Math.max(lower, (viewing.clipEndMs ?? naturalEnd * 1000) / 1000);
      const lastFrame = Math.max(lower, upper - frame / 2);
      const next = Math.min(lastFrame, Math.max(lower, video.currentTime + direction * frame));
      video.currentTime = next;
      setViewerPositionMs(Math.round(next * 1000));
    },
    [viewing],
  );

  const openClipEditor = () => {
    const video = viewerVideo.current;
    if (!video || !viewing || viewing.kind !== "video" || viewing.clipSourceAssetId !== null) return;
    const duration = Math.round((Number.isFinite(video.duration) ? video.duration : 0) * 1000);
    if (duration <= 0) {
      setError("The video duration is not ready yet. Press play, then try again.");
      return;
    }
    const position = Math.min(Math.round(video.currentTime * 1000), Math.max(0, duration - 10));
    video.pause();
    setViewerDurationMs(duration);
    setClipStartMs(position);
    setClipEndMs(duration);
    setClipName("");
    setClipPreviewing(false);
    setClipOpen(true);
    setError(null);
  };

  const closeClipEditor = useCallback(() => {
    if (clipPreviewing) viewerVideo.current?.pause();
    setClipPreviewing(false);
    setClipOpen(false);
  }, [clipPreviewing]);

  const saveVideoClip = async () => {
    if (!viewing || viewing.kind !== "video") return;
    if (clipEndMs <= clipStartMs) {
      setError("Choose an end point after the start point.");
      return;
    }
    setCreatingClip(true);
    setError(null);
    try {
      const result =
        viewing.state === "linked"
          ? await createVirtualClip(
              viewing.id,
              clipStartMs,
              clipEndMs,
              clipName.trim() || null,
              activeBoardId,
              videoQualityUrl,
            )
          : await renderVideoClip(
              viewing.id,
              clipStartMs,
              clipEndMs,
              clipName.trim() || null,
              activeBoardId,
              clipPrecise,
            );
      setNotice({
        imported: 1,
        duplicates: 0,
        failed: [],
        clipped: result.asset.originalName ?? "Video clip",
      });
      setClipOpen(false);
      await refresh();
      await refreshBoards();
      setViewing((current) => current?.id === viewing.id ? result.asset : current);
    } catch (e) {
      setError(String(e));
    } finally {
      setCreatingClip(false);
    }
  };

  const takeVideoSnapshot = useCallback(async () => {
    if (!viewing || viewing.kind !== "video" || capturingFrame) return;
    const video = viewerVideo.current;
    if (!video || !Number.isFinite(video.currentTime)) {
      setError("The video is not ready for a snapshot yet.");
      return;
    }

    setCapturingFrame(true);
    setError(null);
    try {
      const positionMs = Math.max(0, Math.round(video.currentTime * 1000));
      const result =
        viewing.state === "linked"
          ? await captureRenderedVideoFrame(
              viewing.id,
              positionMs,
              await renderedFramePng(video),
              activeBoardId,
            )
          : await captureVideoFrame(viewing.id, positionMs, activeBoardId);
      setNotice({
        imported: result.duplicate ? 0 : 1,
        duplicates: result.duplicate ? 1 : 0,
        failed: [],
        captured: result.asset.originalName ?? "Video snapshot",
      });
      setViewerMessage(result.duplicate ? "Frame already in your library." : "Snapshot saved to Screenshots.");
      await refresh();
      await refreshBoards();
    } catch (e) {
      setError(String(e));
    } finally {
      setCapturingFrame(false);
    }
  }, [activeBoardId, capturingFrame, refresh, refreshBoards, viewing]);

  useEffect(() => {
    if (!viewing || confirmation || openboardTargets) return;
    const onKeyDown = (event: KeyboardEvent) => {
      const target = event.target as HTMLElement | null;
      if (target?.matches("input, textarea, select, [contenteditable='true']")) return;
      const key = event.key.toLowerCase();
      if (
        viewing.kind === "video" &&
        !event.ctrlKey &&
        !event.metaKey &&
        !event.altKey &&
        !event.repeat &&
        (key === "w" || key === "e")
      ) {
        event.preventDefault();
        scrubFrame(key === "w" ? -1 : 1);
      } else if (event.key === "ArrowLeft" && !clipOpen && target?.tagName !== "VIDEO") {
        event.preventDefault();
        stepViewer(-1);
      } else if (event.key === "ArrowRight" && !clipOpen && target?.tagName !== "VIDEO") {
        event.preventDefault();
        stepViewer(1);
      } else if (
        event.shiftKey &&
        !event.ctrlKey &&
        !event.metaKey &&
        key === "s" &&
        viewing.kind === "video" &&
        !event.repeat
      ) {
        event.preventDefault();
        void takeVideoSnapshot();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [clipOpen, confirmation, scrubFrame, stepViewer, takeVideoSnapshot, viewing, openboardTargets]);

  /** Selected references that still live on someone else's server. */
  const selectedLinked = useMemo(
    () =>
      assets
        .filter(
          (asset) =>
            selected.has(asset.id) &&
            asset.state === "linked" &&
            asset.clipSourceAssetId === null,
        )
        .map((asset) => asset.id),
    [assets, selected],
  );

  const showBoard = (id: number | null) => {
    if (id !== activeBoardId || searchFilter) setLoading(true);
    setActiveBoardId(id);
    setSearching(false);
    setSearchFilter(null);
    setSearchQuery("");
    setShowDismissed(false);
    clearSelection();
    window.scrollTo(0, 0);
  };

  const searchAllReferences = () => {
    if (!searchQuery.trim()) return;
    setLoading(true);
    setSearching(true);
    setActiveBoardId(null);
    setSearchFilter(searchQuery.trim());
    clearSelection();
    window.scrollTo(0, 0);
  };

  const refreshDismissed = useCallback(async () => {
    try {
      setDismissed(await listDismissed(500));
    } catch (e) {
      setError(String(e));
    }
  }, []);

  const openDismissed = async () => {
    setShowDismissed(true);
    clearSelection();
    window.scrollTo(0, 0);
    await refreshDismissed();
  };

  /** Lets a reference be offered by sync again. Does not restore it by itself. */
  const allowAgain = async (urls: string[]) => {
    try {
      await undismiss(urls);
      await refreshDismissed();
    } catch (e) {
      setError(String(e));
    }
  };

  const runSync = async () => {
    setSyncing(true);
    setNotice(null);
    setError(null);
    setSyncError(null);
    try {
      if (DEMO_MODE) {
        await new Promise((resolve) => window.setTimeout(resolve, 1200));
        const report = await importPaths(DEMO_X_PATHS);
        setNotice({
          imported: report.imported.length,
          duplicates: report.duplicates,
          failed: report.failed,
          syncedFrom: `${syncFolder || "All bookmarks"} · ${DEMO_X_PATHS.length} found`,
          images: report.imported.length,
          videos: 0,
          stoppedBecause: "Reached the end of this demo bookmark folder.",
          moreAvailable: false,
          scanned: `${DEMO_X_PATHS.length} posts over 1 page`,
        });
        setSyncOpen(false);
        await refresh();
        await refreshBoards();
        return;
      }
      const report = await syncFromX({
        limit: syncBatch,
        folder: syncFolder || undefined,
        from: syncFrom || undefined,
        to: syncTo || undefined,
        kinds: syncKinds,
        download: syncDownload,
      });
      setNotice({
        imported: report.imported,
        duplicates: report.duplicates,
        dismissed: report.dismissed,
        failed: report.failed,
        syncedFrom: `${report.source} · ${report.found} found`,
        images: report.images,
        videos: report.videos,
        stoppedBecause: report.stoppedBecause,
        moreAvailable: report.moreAvailable,
        scanned: `${report.postsScanned} posts over ${report.pages} page${
          report.pages === 1 ? "" : "s"
        }`,
      });
      setSyncOpen(false);
      await refresh();
      await refreshBoards();
    } catch (e) {
      setSyncError(String(e));
      setError(String(e));
    } finally {
      setSyncing(false);
    }
  };

  /** Copies one link per line. The viewer covers the notice, so it shows its own. */
  const copyLinks = async (items: Asset[], announce = true) => {
    const { links, withoutLink } = sourceLinks(items);
    setError(null);
    if (links.length > 0) {
      try {
        await navigator.clipboard.writeText(links.join("\n"));
      } catch {
        setError("Couldn’t copy to the clipboard. Please try again.");
        return;
      }
      setLinksCopied(true);
    }
    if (announce) {
      setNotice({ imported: 0, duplicates: 0, failed: [],
        copied: { links: links.length, references: items.length - withoutLink, withoutLink } });
    }
  };

  useEffect(() => {
    if (!linksCopied) return;
    const timer = window.setTimeout(() => setLinksCopied(false), 2000);
    return () => window.clearTimeout(timer);
  }, [linksCopied, viewing?.id]);

  const openBoardPicker = (from: CaptureBoard | null = null) => {
    setBoardPicker({ assetIds: [...selected], from });
    setBoardPickerQuery("");
    setBoardPickerError(null);
  };

  const chooseBoard = async (board: Board) => {
    if (!boardPicker || boardPickerBusy) return;
    setBoardPickerBusy(true);
    setBoardPickerError(null);
    try {
      const { from, assetIds } = boardPicker;
      const count = from ? await moveToBoard(from.id, board.id, assetIds) : await addToBoard(board.id, assetIds);
      clearSelection();
      setBoardPicker(null);
      setNotice({ imported: 0, duplicates: 0, failed: [], filing: { action: from ? "move" : "add", count, board } });
      window.requestAnimationFrame(() => {
        if (document.activeElement === document.body && !document.querySelector("dialog[open]")) {
          document.querySelector<HTMLButtonElement>('.tile__preview[tabindex="0"]')?.focus({ preventScroll: true });
        }
      });
      await refreshBoards();
      await refresh();
    } catch {
      setBoardPickerError("Couldn’t file these references. Choose a board and try again.");
    } finally {
      setBoardPickerBusy(false);
    }
  };

  const editBoard = (next: BoardDialog) => {
    setBoardName(next.kind === "rename" ? next.board.name : "");
    setBoardError(null);
    setBoardDialog(next);
  };

  const saveBoard = async () => {
    const name = boardName.trim();
    if (!boardDialog || !name || boardBusy) return;
    setBoardBusy(true);
    setBoardError(null);
    try {
      if (boardDialog.kind === "rename") {
        await renameBoard(boardDialog.board.id, name);
      } else {
        const board = await createBoard(name);
        if (boardDialog.assetIds.length) await addToBoard(board.id, boardDialog.assetIds);
        showBoard(board.id);
        // The get-or-create command can return the board already being viewed.
        if (activeBoardId === board.id) await refresh();
      }
      await refreshBoards();
      setBoardDialog(null);
    } catch (e) {
      setBoardError(String(e));
    } finally {
      setBoardBusy(false);
    }
  };

  const saveBoardOrder = async (next: Board[]) => {
    setBoards(next);
    try {
      await reorderBoards(next.map((board) => board.id));
    } catch (e) {
      setError(String(e));
      await refreshBoards();
    }
  };

  const askDeleteBoard = (board: Board) => setConfirmation({
    title: "Delete board?",
    detail: `“${board.name}” will be removed. Its references will stay in your library.`,
    action: "Delete board",
    danger: true,
    run: async () => {
      await deleteBoard(board.id);
      if (activeBoardId === board.id) showBoard(null);
      await refreshBoards();
    },
  });

  const removeSelectionFromBoard = async () => {
    if (!activeBoard) return;
    try {
      const count = await removeFromBoard(activeBoard.id, [...selected]);
      clearSelection();
      setNotice({ imported: 0, duplicates: 0, failed: [], filing: { action: "remove", count, board: activeBoard } });
      await refresh();
      await refreshBoards();
    } catch (e) {
      setError(String(e));
    }
  };

  const requestDelete = (items: Asset[], fromViewer = false) => {
    if (items.length === 0) return;
    const single = items.length === 1;
    const fromSource = items.filter((asset) => asset.remoteUrl || asset.sourceUrl).length;
    setConfirmation({
      title: single ? "Delete this reference?" : `Delete ${items.length} references?`,
      detail: single
        ? "This removes the reference from all boards and erases Burrow’s copy. Your original file stays on disk."
        : "This removes these references from all boards and erases Burrow’s copies. Your original files stay on disk.",
      extra: fromSource > 0
        ? "Linked references will also be skipped on future syncs. You can allow them again from Dismissed."
        : undefined,
      action: single ? "Delete reference" : `Delete ${items.length} references`,
      danger: true,
      run: async () => {
        const ids = items.map((asset) => asset.id);
        const addToNotice = fromViewer && deletedInViewer.current;
        // Deleting a video also deletes the virtual clips cut from it.
        const stays = (asset: Asset) => !ids.includes(asset.id)
          && (asset.clipSourceAssetId === null || !ids.includes(asset.clipSourceAssetId));
        const index = sortedAssets.findIndex((asset) => asset.id === ids[0]);
        const next = fromViewer
          ? sortedAssets.slice(index + 1).find(stays) ?? sortedAssets.slice(0, Math.max(0, index)).reverse().find(stays)
          : undefined;
        // Moving on or closing releases the video before its file is unlinked on Windows.
        if (next) {
          setError(null);
          setPlaybackFailed(false);
          setAssets((current) => current.filter(stays));
          setViewing(next);
        } else if (fromViewer) {
          await closeViewer();
        }
        let report;
        try {
          report = await deleteAssets(ids);
        } catch (e) {
          if (next) {
            await refresh();
            setViewing((current) => current && items[0]);
          }
          throw e;
        }
        clearSelection();
        deletedInViewer.current = next !== undefined;
        setNotice((current) => {
          // The viewer covers the notice, so deletions made in one sitting add up.
          const earlier = addToNotice && current?.deleted !== undefined ? current : null;
          return {
            imported: 0,
            duplicates: 0,
            failed: [...(earlier?.failed ?? []), ...report.orphanedFiles.map((path) => ({
              path,
              reason: "Reference removed, but its stored file could not be deleted.",
            }))],
            deleted: (earlier?.deleted ?? 0) + report.deleted,
            dismissed: (earlier?.dismissed ?? 0) + report.dismissed,
            bytesFreed: (earlier?.bytesFreed ?? 0) + report.bytesFreed,
          };
        });
        await refresh();
        await refreshBoards();
      },
    });
  };

  const runConfirmation = async () => {
    if (!confirmation) return;
    setConfirmation(null);
    try {
      await confirmation.run();
    } catch (e) {
      setError(String(e));
    }
  };

  const openConnection = () => {
    setConnectError(null);
    setConnectOpen(true);
  };

  const closeConnection = () => {
    setConnectOpen(false);
    setAuthTokenInput("");
    setCt0Input("");
  };

  const openSync = () => {
    if (!xState?.connected) { openConnection(); return; }
    setSyncError(null);
    setSyncOpen(true);
    if (folders.length || foldersLoading) return;
    setFoldersLoading(true);
    setFoldersError(null);
    (DEMO_MODE
      ? Promise.resolve(["a16z", "Design references", "Future of media"])
      : xFolders())
      .then(setFolders)
      .catch((e) => setFoldersError(String(e)))
      .finally(() => setFoldersLoading(false));
  };

  const editLinks = (text: string, target: CaptureBoard | null) => {
    linkSession.current += 1;
    setLinkInput(text);
    setLinkBoardId(target && boards.some((board) => board.id === target.id) ? target.id : null);
    setLinkError(null);
    setLinkFailures([]);
    setLinkOpen(true);
  };
  const openLinkDialog = () => editLinks("", captureBoard);
  const closeLinkDialog = () => {
    linkSession.current += 1;
    setLinkOpen(false);
  };
  const retryCaptureFiling = async () => {
    const placement = notice?.capture?.board;
    if (!placement?.pending || filingCapture) return;
    setFilingCapture(true);
    setError(null);
    try {
      const added = await addToBoard(placement.board.id, placement.ids);
      setNotice((current) => current === notice && current?.capture
        ? { ...current, capture: { ...current.capture, board: { ...placement, added, pending: false } } }
        : current);
      await refresh();
      await refreshBoards();
    } catch {
      setError("The references are saved in your library. Burrow couldn’t add them to that board.");
    } finally {
      setFilingCapture(false);
    }
  };

  const openStorageFolder = async (folder: "x" | "screenshots") => {
    try {
      const separator = root.includes("\\") ? "\\" : "/";
      await openPath(folder === "x" ? await xDownloadsFolder() : `${root}${separator}Screenshots`);
    } catch (e) {
      setError(`Could not open the folder: ${String(e)}`);
    }
  };

  const activeColorQuery = normalizedColorQuery(searchFilter);
  const filtersApplied = sourceFilter !== "all" || mediaFilter !== "all";
  const referenceCount = sortedAssets.length;
  const viewTitle = showDismissed ? "Dismissed" : activeBoard?.name ?? "All references";
  const heading = showDismissed ? `${dismissed.length} kept out of sync`
    : searching ? "Searching…"
    : loading ? "Loading…"
    : `${referenceCount.toLocaleString()} ${searchFilter ? (referenceCount === 1 ? "match" : "matches") : (referenceCount === 1 ? "reference" : "references")}`;
  const operation = [
    importingCount !== null && (importingCount === 1 ? "Importing file or folder…" : `Importing ${importingCount} files or folders…`),
    addingLinks && "Saving links…",
    syncing && "Syncing X bookmarks…",
    downloading.size > 0 && `Downloading ${downloading.size}…`,
  ].filter(Boolean).join(" · ");
  const activeSort = SORT_OPTIONS.find((option) => option.key === sortKey)!;
  const shownPlacement = notice?.capture?.board;
  const captureBoardExists = Boolean(shownPlacement && boards.some((board) => board.id === shownPlacement.board.id));
  const showSaved = (id: number | null) => { clearFilters(); showBoard(id); };
  const boardOptions = boardPicker ? boards.filter((board) =>
    board.id !== (boardPicker.from?.id ?? activeBoardId)
    && board.name.toLocaleLowerCase().includes(boardPickerQuery.trim().toLocaleLowerCase())) : [];
  const viewerIndex = viewing ? sortedAssets.findIndex((asset) => asset.id === viewing.id) : -1;
  const syncDatesInvalid = Boolean(syncFrom && syncTo && syncFrom > syncTo);
  const showOpenboard = (ids: number[]) => {
    if (openboardBusy) return;
    viewerVideo.current?.pause();
    setOpenboardTargets(ids);
    setOpenboardConnection(null);
    setOpenboardNewCode(false);
    setOpenboardMessage(null);
    void checkOpenboard(openboardStatus);
  };
  const checkOpenboard = async (check: () => Promise<OpenboardStatus>) => {
    setOpenboardBusy(true);
    setOpenboardError(null);
    try {
      const status = await check();
      setOpenboardConnection(status);
      setOpenboardPort(status.port);
      if (status.connected) {
        const boards = await openboardBoards();
        setOpenboardList(boards);
        setOpenboardChoice(boards[0]?.id ?? "");
      }
    } catch (e) { setOpenboardError(String(e)); }
    finally { setOpenboardBusy(false); }
  };
  const connectOpenboard = async () => {
    if (openboardBusy) return;
    setOpenboardBusy(true); setOpenboardError(null);
    try {
      const status = await pairOpenboard(openboardCode, openboardPort);
      setOpenboardConnection(status); setOpenboardCode("");
      const boards = await openboardBoards();
      setOpenboardList(boards); setOpenboardChoice(boards[0]?.id ?? "");
    } catch (e) { setOpenboardError(String(e)); }
    finally { setOpenboardBusy(false); }
  };
  const sendOpenboard = async () => {
    if (!openboardTargets?.length || !openboardChoice || openboardBusy) return;
    setOpenboardBusy(true); setOpenboardError(null);
    try {
      const report = await sendToOpenboard(openboardTargets, openboardChoice, openboardCopy);
      setOpenboardMessage(`${report.added} added to “${report.boardTitle}”${report.duplicates ? `; ${report.duplicates} already there` : ""}.`);
    } catch (e) { setOpenboardError(String(e)); }
    finally { setOpenboardBusy(false); }
  };
  const xConnectionLabel = xChecking ? "Checking…" : xState?.connected ? "Connected" : "Connect account";

  const tryExamples = async () => {
    if (importingCount !== null) return;
    setImportingCount(3); setError(null);
    try {
      const report = await addOnboardingExamples();
      setNotice({ imported: report.imported.length, duplicates: report.duplicates, failed: report.failed });
      returnToLibrary();
      await refresh(); await refreshBoards(); await refreshOnboarding();
    } catch { setError("The examples couldn’t be added. Try again, or add your own files."); }
    finally { setImportingCount(null); }
  };
  const createGuidedBoard = async () => {
    try {
      const ids = selected.size ? [...selected] : (await listAssets(1, 0)).map(asset => asset.id);
      if (!ids.length) { setError("Save a reference first, then create a board."); return; }
      editBoard({ kind: "create", assetIds: ids });
    } catch { setError("Couldn’t open your references. Try creating the board again."); }
  };
  const openGuidedReference = async () => {
    try {
      const first = sortedAssets[0] ?? (await listAssets(1, 0))[0];
      if (!first) { setError("Save a reference first, then open it here."); return; }
      setError(null); setPlaybackFailed(false); setViewing(first);
    } catch { setError("Couldn’t open that reference. Try again from the library."); }
  };

  return (
    <div className={`app${dragging ? " app--dragging" : ""}`}>
      <aside className="rail" id="library-navigation" aria-label="Library navigation">
        <div className="rail__brand">
          <img src={burrowMark} alt="" width={32} height={32} />
          <span>Burrow</span>
        </div>

        <div className="rail__scroll">
          <nav className="rail__nav" aria-label="Library">
            <button type="button" className={`rail__item${activeBoardId === null && !showDismissed ? " rail__item--active" : ""}`}
              aria-current={activeBoardId === null && !showDismissed ? "page" : undefined} onClick={() => showBoard(null)}>
              <Icon name="stack" />
              <span className="rail__name">All references</span>
            </button>
            <button type="button" className={`rail__item${showDismissed ? " rail__item--active" : ""}`}
              aria-current={showDismissed ? "page" : undefined} onClick={() => void openDismissed()}>
              <Icon name="archive" />
              <span className="rail__name">Dismissed</span>
            </button>
          </nav>

          <div className="rail__heading">
            <h2 id="boards-heading">Boards</h2>
            <button type="button" className="iconButton" aria-label="New board" title="New board"
              onClick={() => editBoard({ kind: "create", assetIds: [] })}>
              <Icon name="plus" size={16} />
            </button>
          </div>
          <BoardList boards={boards} activeId={showDismissed ? null : activeBoardId} onOpen={showBoard}
            onReorder={(next) => void saveBoardOrder(next)} onRename={(board) => editBoard({ kind: "rename", board })} onDelete={askDeleteBoard} />
        </div>

        <div className="rail__foot">
          <button type="button" className="button button--quiet rail__openboard" disabled={openboardBusy} onClick={() => showOpenboard([])}>
            <Icon name="external" size={16} /> Openboard
          </button>
          <div className="rail__x">
            <button type="button" className="rail__xStatus" aria-haspopup="dialog"
              title="Manage X connection" onClick={openConnection}>
              <span className="rail__xIcon"><Icon name="x" size={15} /></span>
              <span className="rail__xText">
                <strong>X bookmarks</strong>
                <small><i className={xState?.connected ? "is-connected" : ""} />{xConnectionLabel}</small>
              </span>
            </button>
            <button type="button" className="button button--quiet rail__sync" aria-label="Sync X bookmarks"
              title={xState?.connected ? "Sync X bookmarks" : "Connect X to sync bookmarks"}
              disabled={!xState?.connected || xChecking} onClick={openSync}>
              <Icon name="sync" size={15} /> Sync
            </button>
          </div>
          <div className="rail__utilities">
            {root && (
              <Popover label="Open file locations" align="start" position="above" buttonClass="button button--quiet rail__files"
                trigger={<><Icon name="folder" size={17} /><span>Files</span><Icon name="chevron" size={13} /></>}>
                {(close) => <>
                  <button type="button" className="popover__option" onClick={() => { close(); void openStorageFolder("screenshots"); }}>
                    <Icon name="camera" size={16} /> Screenshots <Icon name="external" size={14} />
                  </button>
                  <button type="button" className="popover__option" onClick={() => { close(); void openStorageFolder("x"); }}>
                    <Icon name="download" size={16} /> X downloads <Icon name="external" size={14} />
                  </button>
                  <div className="popover__location">
                    <strong>Library location</strong>
                    <span title={root}>{root}</span>
                  </div>
                </>}
              </Popover>
            )}
            <span className="rail__utilitiesSpacer" />
            <Popover label="Help" position="above" buttonClass="iconButton" trigger={<Icon name="help" />}>
              {(close) => <>
                <button type="button" className="popover__option" onClick={() => { close(); void onboardingAction({ type: "replay" }); }}>
                  <Icon name="play" size={16} /> Getting started
                </button>
                <button type="button" className="popover__option" onClick={() => { close(); setShortcutsOpen(true); }}>
                  <Icon name="keyboard" size={16} /> Keyboard shortcuts
                </button>
              </>}
            </Popover>
            <button type="button" className="iconButton"
              onClick={() => setTheme((current) => current === "light" ? "dark" : "light")}
              aria-label={theme === "light" ? "Switch to dark mode" : "Switch to light mode"}
              title={theme === "light" ? "Switch to dark mode" : "Switch to light mode"}>
              <Icon name={theme === "light" ? "moon" : "sun"} />
            </button>
          </div>
        </div>
      </aside>

      <main className={`main${selected.size ? " main--selecting" : ""}${selected.size && canShowTip("selection") ? " main--selectionHint" : ""}`} aria-label="Reference library">
        <header className="bar">
          <div className="bar__heading">
            <div className="bar__identity">
              <h1 title={viewTitle}>{viewTitle}</h1>
              <span className="bar__count" aria-live="polite">{heading}</span>
            </div>
            {activeBoard && !showDismissed && (
              <Popover label="Board options" align="start" buttonClass="iconButton" trigger={<Icon name="more" />}>
                {(close) => <>
                  <button type="button" className="popover__option" onClick={() => { close(); editBoard({ kind: "rename", board: activeBoard }); }}>
                    <Icon name="edit" size={16} /> Rename board
                  </button>
                  <button type="button" className="popover__option" disabled={sortedAssets.length === 0}
                    onClick={() => { close(); void copyLinks(sortedAssets); }}>
                    <Icon name="copy" size={16} /> {sortedAssets.length < activeBoard.itemCount ? "Copy links shown" : "Copy all links"}
                  </button>
                  <button type="button" className="popover__option popover__option--danger" onClick={() => { close(); askDeleteBoard(activeBoard); }}>
                    <Icon name="trash" size={16} /> Delete board…
                  </button>
                </>}
              </Popover>
            )}
            {!showDismissed && (
              <div className="bar__actions">
                <button type="button" className="button bar__addLink" aria-label="Add link" aria-haspopup="dialog"
                  title="Add link" disabled={addingLinks} onClick={openLinkDialog}>
                  <Icon name="link" /><span>Add link</span>
                </button>
                <button type="button" className="button button--primary bar__addFiles" aria-label="Add files"
                  title={captureBoard ? `Add files to ${captureBoard.name}` : "Add files to library"}
                  disabled={importingCount !== null} onClick={() => void pickMedia()}>
                  <Icon name="plus" /><span>Add files</span>
                </button>
              </div>
            )}
          </div>
          {!showDismissed && (
            <div className="bar__tools">
              <form className="search" role="search" onSubmit={(event) => { event.preventDefault(); applySearch(searchQuery); }}>
                {activeColorQuery
                  ? <span className="search__colour" title={activeColorQuery} style={{ background: activeColorQuery }} />
                  : <Icon name="search" size={18} />}
                <input ref={searchInput} type="search" value={searchQuery} spellCheck={false}
                  onChange={(event) => setSearchQuery(event.target.value)}
                  placeholder={activeBoard ? "Search this board…" : "Search names, notes, links or #hex…"}
                  aria-label={activeBoard ? "Search this board" : "Search library"} aria-keyshortcuts="Control+K Meta+K" />
                {searchQuery ? (
                  <button type="button" className="iconButton" title="Clear search" aria-label="Clear search"
                    onClick={() => { setSearchQuery(""); applySearch(""); searchInput.current?.focus(); }}>
                    <Icon name="close" size={15} />
                  </button>
                ) : <kbd className="search__hint">Ctrl K</kbd>}
              </form>
              <Popover label="Filter references" buttonClass={`button bar__filter${filtersApplied ? " bar__filter--active" : ""}`}
                trigger={<><Icon name="filter" size={16} /><span>Filters</span></>}>
                {() => <div className="filterFields">
                  <label className="field"><span>Source</span>
                    <select aria-label="Filter references by source" value={sourceFilter}
                      onChange={(event) => filterSource(event.target.value as SourceFilter)}>
                      {Object.entries(SOURCE_LABELS).map(([value, label]) => <option key={value} value={value}>{label}</option>)}
                    </select>
                  </label>
                  <label className="field"><span>Media</span>
                    <select aria-label="Filter references by media type" value={mediaFilter}
                      onChange={(event) => filterMedia(event.target.value as MediaFilter)}>
                      {Object.entries(MEDIA_LABELS).map(([value, label]) => <option key={value} value={value}>{label}</option>)}
                    </select>
                  </label>
                  {filtersApplied && <button type="button" className="button button--quiet" onClick={clearFilters}>Clear filters</button>}
                </div>}
              </Popover>
              <Popover label={`Sort references: ${activeSort.label}, ${directionLabel(sortKey, sortDirection)}`} buttonClass="button bar__sort"
                trigger={<><Icon name="sort" size={16} /><span>{activeSort.short}</span><Icon name={sortDirection === "asc" ? "arrowUp" : "arrowDown"} size={14} /></>}>
                {(close) => <>
                  <p className="popover__heading">Sort by</p>
                  <div role="group" aria-label="Sort by">
                    {SORT_OPTIONS.map(({ key, label }) => (
                      <button key={key} type="button" className="popover__option" aria-pressed={sortKey === key} onClick={() => {
                        if (sortKey !== key) { setSortKey(key); setSortDirection(defaultDirection(key)); }
                        close();
                      }}>
                        <span>{label}</span>{sortKey === key && <Icon name="check" size={16} />}
                      </button>
                    ))}
                  </div>
                  {sortKey === "xSaved" && <p className="popover__hint">X provides bookmark order. The date you bookmarked a post is unavailable.</p>}
                  <div className="popover__divider" />
                  <button type="button" className="popover__option" onClick={() => setSortDirection((value) => value === "asc" ? "desc" : "asc")}
                    aria-label={`Reverse sort order: ${directionLabel(sortKey, sortDirection)}`}>
                    <span>{directionLabel(sortKey, sortDirection)}</span>
                    <Icon name={sortDirection === "asc" ? "arrowUp" : "arrowDown"} size={16} />
                  </button>
                </>}
              </Popover>
              <div className="viewSwitch" role="group" aria-label="Library layout">
                <button type="button" className="iconButton" aria-label="Gallery view" title="Gallery view"
                  aria-pressed={viewLayout === "grid"} onClick={() => setViewLayout("grid")}><Icon name="grid" size={16} /></button>
                <button type="button" className="iconButton" aria-label="List view" title="List view"
                  aria-pressed={viewLayout === "list"} onClick={() => setViewLayout("list")}><Icon name="list" size={18} /></button>
              </div>
            </div>
          )}
          {!showDismissed && (filtersApplied || (activeBoard && searchQuery.trim())) && (
            <div className="bar__context">
              {sourceFilter !== "all" && <button type="button" className="filterChip" onClick={() => filterSource("all")}
                aria-label={`Remove source filter: ${SOURCE_LABELS[sourceFilter]}`}>{SOURCE_LABELS[sourceFilter]}<Icon name="close" size={13} /></button>}
              {mediaFilter !== "all" && <button type="button" className="filterChip" onClick={() => filterMedia("all")}
                aria-label={`Remove media filter: ${MEDIA_LABELS[mediaFilter]}`}>{MEDIA_LABELS[mediaFilter]}<Icon name="close" size={13} /></button>}
              {activeBoard && searchQuery.trim() && <button type="button" className="button button--quiet bar__broaden"
                onClick={searchAllReferences}>Search all references<Icon name="right" size={14} /></button>}
            </div>
          )}
          {operation && <div className="operation" role="status"><span className="spinner" />{operation}</div>}
        </header>

        <Onboarding status={onboarding} error={onboardingError} busy={onboardingBusy}
          blocked={Boolean(viewing || linkOpen || connectOpen || syncOpen || boardDialog || boardPicker || confirmation || shortcutsOpen || editingNote || openboardTargets)}
          importing={importingCount !== null}
          onStart={() => { void onboardingAction({ type: "start" }); }}
          onSkip={() => { void onboardingAction({ type: "skip" }); }}
          onFinish={() => { void onboardingAction({ type: "finish" }); }}
          onRetry={() => { if (onboarding?.progress.mode === "skipped") void onboardingAction({ type: "skip" }); else void refreshOnboarding(); }}
          onFiles={() => { void pickMedia(); }} onLink={openLinkDialog} onExamples={() => { void tryExamples(); }}
          onBoard={() => { void createGuidedBoard(); }} onView={() => { void openGuidedReference(); }}
          onX={openConnection} onOpenboard={() => { showOpenboard([]); }} />
        {searchQuery.trim() && canShowTip("search") && !showDismissed && (
          <FeatureHint tip="search" onDismiss={dismissTip}>Search names, notes, accounts and links. Enter a hex colour such as <kbd>#3d6fb1</kbd> to find a matching palette.</FeatureHint>
        )}

        {error && !viewing && (
          <div className="banner banner--error" role="alert">
            <Icon name="warning" size={16} /> <span>{error}</span>
            <button type="button" className="iconButton banner__dismiss" onClick={() => setError(null)}
              aria-label="Dismiss error" title="Dismiss error"><Icon name="close" size={15} /></button>
          </div>
        )}

        {notice && (
          <div className="banner" role="status">
            {notice.clipped ? (
              <>
                Clip saved: <strong>{notice.clipped}</strong>
              </>
            ) : notice.captured ? (
              <>
                Snapshot saved: <strong>{notice.captured}</strong>
                {notice.duplicates > 0 && <> · already in library</>}
              </>
            ) : notice.deleted !== undefined ? (
              <>
                <strong>{notice.deleted}</strong> deleted
                {notice.bytesFreed ? <> · {formatBytes(notice.bytesFreed)} freed</> : null}
                {notice.dismissed ? (
                  <> · {notice.dismissed} will not be re-synced</>
                ) : null}
              </>
            ) : notice.capture ? (
              <>
                {shownPlacement?.pending ? <span>Saved in the library. Couldn’t add to <strong>{shownPlacement.board.name}</strong>.</span>
                  : shownPlacement && shownPlacement.added > 0 ? <span><strong>{shownPlacement.added}</strong> added to <strong>{shownPlacement.board.name}</strong></span>
                  : shownPlacement && shownPlacement.ids.length > 0 ? <span>Already on <strong>{shownPlacement.board.name}</strong></span>
                  : notice.imported > 0 ? <span><strong>{notice.imported}</strong> saved to the library</span>
                  : notice.duplicates > 0 ? <span>Already in the library</span>
                  : notice.failed.length > 0 ? <span>Couldn’t save {notice.capture.kind === "links" ? "these links" : "these files"}</span>
                  : notice.dismissed ? <span>Previously dismissed links were skipped</span>
                  : <span>No supported {notice.capture.kind} found</span>}
                {notice.duplicates > 0 && notice.imported > 0 && <span>{notice.duplicates} already saved</span>}
                {notice.dismissed && (notice.imported > 0 || notice.duplicates > 0) ? <span>{notice.dismissed} previously dismissed</span> : null}
                {shownPlacement?.pending && captureBoardExists && <button type="button" className="button banner__action"
                  disabled={filingCapture} onClick={() => void retryCaptureFiling()}>Retry adding to board</button>}
                {(shownPlacement?.ids.length || notice.imported) ? (
                  <button type="button" className="button button--quiet banner__action"
                    onClick={() => showSaved(shownPlacement && !shownPlacement.pending && captureBoardExists ? shownPlacement.board.id : null)}>
                    {shownPlacement && !shownPlacement.pending && captureBoardExists ? "View board" : "View library"}
                  </button>
                ) : null}
                {!!notice.capture.retryLinks?.length && !linkOpen && <button type="button" className="button banner__action" disabled={addingLinks}
                  onClick={() => editLinks(notice.capture!.retryLinks!.join("\n"), shownPlacement?.board ?? null)}>Edit failed links</button>}
              </>
            ) : notice.copied ? (
              <>
                {notice.copied.links > 0
                  ? <span>Copied <strong>{notice.copied.links} link{notice.copied.links === 1 ? "" : "s"}</strong>
                    {notice.copied.references > notice.copied.links && <> for {notice.copied.references} references</>}</span>
                  : <span>No links to copy</span>}
                {notice.copied.withoutLink > 0 && <span>· {notice.copied.withoutLink} added from this computer {notice.copied.withoutLink === 1 ? "has" : "have"} no link</span>}
              </>
            ) : notice.filing ? (
              <span>{notice.filing.count > 0
                ? <><strong>{notice.filing.count}</strong> {notice.filing.action === "remove" ? "removed from" : `${notice.filing.action === "move" ? "moved" : "added"} to`} <strong>{notice.filing.board.name}</strong></>
                : <>Already on <strong>{notice.filing.board.name}</strong></>}</span>
            ) : notice.downloaded !== undefined ? (
              <>
                <strong>{notice.downloaded}</strong> downloaded
                {notice.bytesWritten ? <> · {formatBytes(notice.bytesWritten)}</> : null}
                {/* Not a failure: the bytes were already here, so the link was
                    merged into the copy that has them. */}
                {notice.deduplicated ? (
                  <> · {notice.deduplicated} already in library</>
                ) : null}
              </>
            ) : (
              <>
                <strong>{notice.imported}</strong> imported
                {notice.duplicates > 0 && <> · {notice.duplicates} already in library</>}
                {notice.images !== undefined && (notice.images > 0 || notice.videos! > 0) && (
                  <> ({notice.images} image{notice.images === 1 ? "" : "s"},{" "}
                  {notice.videos} video{notice.videos === 1 ? "" : "s"})</>
                )}
                {notice.dismissed ? (
                  <> · {notice.dismissed} skipped (deleted before)</>
                ) : null}
                {notice.syncedFrom && <> · from {notice.syncedFrom}</>}
                {notice.syncedFrom && activeBoard && <button type="button" className="button button--quiet banner__action"
                  onClick={() => showSaved(null)}>View library</button>}
                {/* The line that answers "why didn't it get everything?".
                    Without it, a limit and an exhausted list look identical. */}
                {notice.stoppedBecause && (
                  <div className="banner__why">
                    {notice.stoppedBecause}
                    {notice.scanned && <> · {notice.scanned}</>}
                    {notice.moreAvailable && (
                      <> · <b>ask for a larger number to get more</b></>
                    )}
                  </div>
                )}
              </>
            )}
            {notice.failed.length > 0 && <> · {notice.failed.length} failed</>}
            <button
              type="button"
              className="iconButton banner__dismiss"
              onClick={() => setNotice(null)}
              aria-label="Dismiss"
            >
              <Icon name="close" size={15} />
            </button>
            {notice.failed.length > 0 && (
              <details className="banner__failures"><summary>View failure details</summary>
                <ul className="captureFailures">{notice.failed.map((failure, index) => (
                  <li key={index}>{failure.path && <strong>{failure.path}</strong>}{failure.reason}</li>
                ))}</ul>
              </details>
            )}
          </div>
        )}

        {showDismissed ? (
          <section className="dismissed">
            <p className="dismissed__lede">References you delete from a link or from X stay out of future syncs. Allow one again to make it eligible for the next sync.</p>
            {dismissed.length === 0 ? (
              <div className="dismissed__empty"><Icon name="archive" size={22} /><div><strong>Nothing dismissed</strong><p>Linked references you delete will appear here.</p></div></div>
            ) : (
              <>
                <div className="dismissed__bar">
                  <span>{dismissed.length} reference{dismissed.length === 1 ? "" : "s"}</span>
                  <button type="button" className="button" onClick={() => setConfirmation({
                    title: "Allow all references again?",
                    detail: `Future syncs may pick up these ${dismissed.length} references again.`,
                    action: "Allow all",
                    run: () => allowAgain([]),
                  })}>Allow all again</button>
                </div>
                <ul className="dismissed__list">
                  {dismissed.map((item) => (
                    <li className="dismissed__row" key={item.remoteUrl}>
                      <Icon name="link" />
                      <span className="dismissed__text">
                        <span className="dismissed__title">{item.title ?? item.pageUrl ?? "Untitled reference"}</span>
                        <span className="dismissed__url">{item.pageUrl ?? item.remoteUrl}</span>
                      </span>
                      <button type="button" className="button" onClick={() => void allowAgain([item.remoteUrl])}>Allow again</button>
                    </li>
                  ))}
                </ul>
              </>
            )}
          </section>
        ) : loading ? (
          <div className={`grid${viewLayout === "list" ? " grid--list" : ""}`} aria-hidden="true">
            {Array.from({ length: 6 }, (_, i) => <div className="skeleton" key={i}><span /><span /></div>)}
          </div>
        ) : !referenceCount ? (
          <section className="empty">
            <div className="empty__mark"><Icon name={searchFilter ? "search" : activeBoard ? "folder" : "stack"} size={28} /></div>
            <h2>{searching ? "Searching…" : searchFilter ? "No matching references" : filtersApplied ? "No references match these filters" : activeBoard ? "This board is empty" : "Start your reference library"}</h2>
            <p>{searchFilter
              ? activeColorQuery ? "Try a nearby shade or clear your colour search." : "Try a shorter name, a different word, or a hex colour."
              : filtersApplied ? "Clear the filters to see every reference in this view."
              : activeBoard ? "Drop files or paste a link here. You can also add existing references from your library."
              : "Drop images, videos, or a folder here. You can also paste a link to save a reference."}</p>
            <div className="empty__actions">
              {searchFilter && !searching ? (
                <button type="button" className="button" onClick={() => { setSearchQuery(""); applySearch(""); }}>Clear search</button>
              ) : searching ? null : filtersApplied ? (
                <button type="button" className="button" onClick={clearFilters}>Clear filters</button>
              ) : activeBoard ? (
                <button type="button" className="button" onClick={() => showBoard(null)}>Browse library</button>
              ) : (
                <>
                  <button type="button" className="button button--primary" disabled={importingCount !== null} onClick={() => void pickMedia()}><Icon name="plus" /> Add files</button>
                  <button type="button" className="button" onClick={openLinkDialog}><Icon name="link" /> Add link</button>
                </>
              )}
            </div>
          </section>
        ) : (
          <LibraryGallery assets={sortedAssets} selected={selected} downloading={downloading} layout={viewLayout} sortKey={sortKey}
            onOpen={openViewer} onSelect={selectFromPointer} onSelectAll={selectVisible} onNote={openNote} onDownload={runDownload} onColour={findColour} />
        )}
      </main>

      {linkOpen && (
        <Modal label="Add links" onClose={closeLinkDialog}>
          <DialogHeader title="Add links" description="Save a preview you can return to later." onClose={closeLinkDialog} />
          <form className="dialog__form" onSubmit={(event) => {
            event.preventDefault();
            const board = boards.find((item) => item.id === linkBoardId) ?? null;
            void runAddLinks(urlsIn(linkInput), board, linkSession.current);
          }}>
            <label className="field">
              <span>Links</span>
              <textarea value={linkInput} data-autofocus rows={4} spellCheck={false} disabled={addingLinks}
                placeholder="Paste one or more URLs" onChange={(event) => setLinkInput(event.target.value)} />
            </label>
            <label className="field">
              <span>Save to</span>
              <select value={linkBoardId ?? ""} disabled={addingLinks}
                onChange={(event) => setLinkBoardId(event.target.value ? Number(event.target.value) : null)}>
                <option value="">Library only</option>
                {boards.map((board) => <option key={board.id} value={board.id}>{board.name}</option>)}
              </select>
            </label>
            <p className="fieldHint">Behance projects, Vimeo, public Instagram videos, X posts, YouTube, Spotify, Apple Music, and direct media links.</p>
            {linkError && <p className="inlineError" role="alert">{linkError}</p>}
            {!!linkFailures.length && <details className="formDetails">
              <summary>Why saving failed</summary>
              <ul className="captureFailures">{linkFailures.map((failure, index) => (
                <li key={index}>{failure.path && <strong>{failure.path}</strong>}{failure.reason}</li>
              ))}</ul>
            </details>}
            <div className="dialog__actions">
              <button className="button" type="button" onClick={closeLinkDialog}>{addingLinks ? "Keep browsing" : "Cancel"}</button>
              <button className="button button--primary" type="submit" disabled={addingLinks || !urlsIn(linkInput).length}>
                {addingLinks ? "Saving…" : linkFailures.length ? "Retry links" : urlsIn(linkInput).length > 1 ? `Save ${urlsIn(linkInput).length} links` : "Save link"}
              </button>
            </div>
          </form>
        </Modal>
      )}

      {boardDialog && (
        <Modal label={boardDialog.kind === "rename" ? "Rename board" : "New board"} onClose={() => { if (!boardBusy) setBoardDialog(null); }}>
          <DialogHeader title={boardDialog.kind === "rename" ? "Rename board" : "New board"}
            description={boardDialog.kind === "create" && boardDialog.assetIds.length
              ? `Add ${boardDialog.assetIds.length} selected reference${boardDialog.assetIds.length === 1 ? "" : "s"} to a new board.`
              : undefined}
            onClose={() => { if (!boardBusy) setBoardDialog(null); }} />
          <form className="dialog__form" onSubmit={(event) => { event.preventDefault(); void saveBoard(); }}>
            <label className="field"><span>Board name</span>
              <input value={boardName} maxLength={160} onChange={(event) => setBoardName(event.target.value)}
                placeholder="e.g. Title sequences" data-autofocus disabled={boardBusy} onFocus={(event) => event.currentTarget.select()} />
            </label>
            {boardError && <p className="inlineError" role="alert">{boardError}</p>}
            <div className="dialog__actions">
              <button type="button" className="button" disabled={boardBusy} onClick={() => setBoardDialog(null)}>Cancel</button>
              <button type="submit" className="button button--primary" disabled={boardBusy || !boardName.trim()}>
                {boardBusy ? "Saving…" : boardDialog.kind === "rename" ? "Save name" : "Create board"}
              </button>
            </div>
          </form>
        </Modal>
      )}

      {boardPicker && (
        <Modal label={boardPicker.from ? "Move to board" : "Add to board"} onClose={() => {
          if (!boardPickerBusy) setBoardPicker(null);
        }}>
          <DialogHeader title={boardPicker.from ? "Move to board" : "Add to board"}
            description={`${boardPicker.assetIds.length} selected reference${boardPicker.assetIds.length === 1 ? "" : "s"}`}
            onClose={() => { if (!boardPickerBusy) setBoardPicker(null); }} />
          <div className="boardPicker">
            <label className="field"><span>Find a board</span>
              <input type="search" data-autofocus value={boardPickerQuery} onChange={(event) => setBoardPickerQuery(event.target.value)}
                placeholder="Search board names" disabled={boardPickerBusy} onKeyDown={(event) => {
                  if (event.key === "Enter" && boardOptions.length === 1) {
                    event.preventDefault();
                    void chooseBoard(boardOptions[0]);
                  }
                }} />
            </label>
            {boardPickerError && <p className="inlineError" role="alert">{boardPickerError}</p>}
            <div className="boardPicker__list" aria-label="Boards">
              {boardOptions.length ? boardOptions.map((board) => (
                <button type="button" key={board.id} className="boardPicker__option" onClick={() => void chooseBoard(board)}
                  disabled={boardPickerBusy} title={board.name}>
                  <span className="boardPicker__cover">{board.coverThumbPath
                    ? <img alt="" src={thumbUrl({ thumbPath: board.coverThumbPath })} /> : <Icon name="folder" size={16} />}</span>
                  <span className="boardPicker__name">{board.name}</span>
                  <span className="boardPicker__count" aria-label={`${board.itemCount} references`}>{board.itemCount}</span>
                  <Icon name="right" size={14} />
                </button>
              )) : <p className="fieldHint">{boardPickerQuery.trim() ? "No matching boards" : "No other boards yet"}</p>}
            </div>
            <div className="dialog__actions">
              {!boardPicker.from && <button type="button" className="button dialog__secondary" disabled={boardPickerBusy}
                onClick={() => { editBoard({ kind: "create", assetIds: boardPicker.assetIds }); setBoardPicker(null); }}>
                <Icon name="plus" size={16} /> New board
              </button>}
              <button type="button" className="button button--quiet" disabled={boardPickerBusy}
                onClick={() => setBoardPicker(null)}>{boardPickerBusy ? "Filing…" : "Cancel"}</button>
            </div>
          </div>
        </Modal>
      )}

      {editingNote && (
        <Modal label="Reference details" onClose={cancelNote}>
          <DialogHeader title="Reference details" onClose={cancelNote} />
          <div className="referenceDetails">
            <div className="referenceDetails__header">
              <img src={thumbUrl(editingNote)} alt="" />
              <div><h3>{editingNote.originalName ?? "Untitled reference"}</h3><p>{mediaAvailability(editingNote)}</p></div>
            </div>
            <dl className="referenceDetails__facts">
              <div><dt>Added</dt><dd>{formatImportedDate(editingNote.importedAt)}</dd></div>
              {editingNote.postedAt && <div><dt>Posted</dt><dd>{formatSourceDate(editingNote.postedAt)}</dd></div>}
              {editingNote.width > 0 && editingNote.height > 0 && <div><dt>Dimensions</dt><dd>{editingNote.width} × {editingNote.height}</dd></div>}
              {editingNote.bytes > 0 && <div><dt>File size</dt><dd>{formatBytes(editingNote.bytes)}</dd></div>}
              <div><dt>Format</dt><dd>{editingNote.ext.toUpperCase()}</dd></div>
              {editingNote.durationMs !== null && <div><dt>Duration</dt><dd>{formatDuration(editingNote.durationMs)}</dd></div>}
            </dl>
            {!!editingNote.swatches.length && <div className="referenceDetails__palette" role="group" aria-label="Search by a colour from this reference">
              {editingNote.swatches.map((swatch, index) => (
                <button key={index} type="button" className="button button--quiet" title={`Find similar colours: ${swatch.hex}`}
                  aria-label={`Find references with colour ${swatch.hex}`} disabled={noteSaving || noteDraft !== (editingNote.note ?? "")}
                  onClick={() => { cancelNote(); findColour(swatch.hex); }}>
                  <span style={{ background: swatch.hex }} />
                </button>
              ))}
            </div>}
            {(editingNote.sourceUrl || editingNote.state === "linked") && <div className="referenceDetails__actions">
              {editingNote.sourceUrl && <button type="button" className="button button--quiet referenceDetails__source"
                onClick={() => { void openUrl(editingNote.sourceUrl!).catch(() => setNoteError("Couldn’t open the source link.")); }}>
                <Icon name="external" size={16} /> Open source
              </button>}
              {editingNote.state === "linked" && editingNote.clipSourceAssetId === null && <button type="button" className="button"
                disabled={downloading.size > 0 || noteSaving || noteDraft !== (editingNote.note ?? "")}
                onClick={() => { cancelNote(); void runDownload([editingNote.id]); }}>
                <Icon name="download" size={16} /> {isMusicSource(editingNote.sourceUrl) ? "Save artwork" : "Download"}
              </button>}
            </div>}
          </div>
          <form className="dialog__form" onSubmit={(event) => { event.preventDefault(); void saveNote(editingNote.id); }}>
            <label className="field"><span>Note</span>
              <textarea aria-label="Note" value={noteDraft} rows={3} placeholder="What would you like to remember?" disabled={noteSaving}
                onChange={(event) => setNoteDraft(event.target.value)} onKeyDown={(event) => {
                  if (event.key === "Enter" && (event.ctrlKey || event.metaKey)) { event.preventDefault(); void saveNote(editingNote.id); }
                }} />
            </label>
            {noteError && <p className="inlineError" role="alert">{noteError}</p>}
            <div className="dialog__actions">
              <button type="button" className="button" disabled={noteSaving} onClick={cancelNote}>Close</button>
              <button type="submit" className="button button--primary" disabled={noteSaving || noteDraft === (editingNote.note ?? "")}>
                {noteSaving ? "Saving…" : "Save note"}
              </button>
            </div>
          </form>
        </Modal>
      )}

      {connectOpen && (
        <Modal label="X connection" onClose={closeConnection}>
          <DialogHeader title={DEMO_MODE ? "Connect X (demo)" : "X connection"}
            description={xState?.connected ? "Your X account is connected." : "Connect your account to sync bookmarks."}
            onClose={closeConnection} />
          <form className="dialog__form" onSubmit={(event) => { event.preventDefault(); void connectX(); }}>
            {DEMO_MODE ? (
              <label className="field"><span>Demo account</span><input value="@a16z-demo" readOnly /></label>
            ) : (
              <>
                <details className="formDetails" open={!xState?.hasSession}>
                  <summary>Find your session cookies</summary>
                  <ol>
                    <li>Open <code>x.com</code> in a browser where you’re signed in.</li>
                    <li>Press <kbd>F12</kbd> and choose <strong>Application</strong>.</li>
                    <li>Under <strong>Cookies</strong>, select <strong>https://x.com</strong>.</li>
                    <li>Copy the values for <code>auth_token</code> and <code>ct0</code>.</li>
                  </ol>
                </details>
                <div className="formColumns">
                  <label className="field"><span>auth_token</span><input type="password" value={authTokenInput}
                    spellCheck={false} autoComplete="off" placeholder="Paste auth_token" onChange={(event) => setAuthTokenInput(event.target.value)} /></label>
                  <label className="field"><span>ct0</span><input type="password" value={ct0Input}
                    spellCheck={false} autoComplete="off" placeholder="Paste ct0" onChange={(event) => setCt0Input(event.target.value)} /></label>
                </div>
                <p className="fieldHint">Burrow stores these on this device and sends them only to X. Treat them like a password.</p>
              </>
            )}
            {(connectError || (!xChecking && xState?.hasSession && !xState.connected && xState.detail)) &&
              <p className="inlineError" role="alert">{connectError ?? xState?.detail}</p>}
            <div className="dialog__actions">
              {xState?.hasSession && <button type="button" className="button button--dangerText dialog__secondary" disabled={xChecking}
                onClick={() => void disconnectX()}>Disconnect</button>}
              <button type="submit" className="button button--primary"
                disabled={xChecking || (!DEMO_MODE && (!authTokenInput.trim() || !ct0Input.trim()))}>
                {xChecking ? "Checking connection…" : xState?.hasSession ? "Reconnect" : "Connect X"}
              </button>
            </div>
          </form>
        </Modal>
      )}

      {syncOpen && (
        <Modal label="Sync X bookmarks" onClose={() => setSyncOpen(false)}>
          <DialogHeader title="Sync X bookmarks" description="Choose what to bring into your library." onClose={() => setSyncOpen(false)} />
          <form className="dialog__form" onSubmit={(event) => { event.preventDefault(); if (!syncing && !syncDatesInvalid) void runSync(); }}>
            <fieldset className="syncModes" disabled={syncing}>
              <legend>Save as</legend>
              <label className="syncMode"><input type="radio" name="sync-mode" checked={!syncDownload} onChange={() => setSyncDownload(false)} />
                <span><strong>Linked previews</strong><small>See thumbnails and stream videos as needed.</small></span></label>
              <label className="syncMode"><input type="radio" name="sync-mode" checked={syncDownload} onChange={() => setSyncDownload(true)} />
                <span><strong>Downloaded originals</strong><small>Save the full files to watch offline.</small></span></label>
            </fieldset>
            <fieldset className="formColumns" disabled={syncing}>
              <label className="field"><span>Bookmarks</span><select value={syncFolder} onChange={(event) => setSyncFolder(event.target.value)}>
                <option value="">All bookmarks</option>
                {folders.map((folder) => <option key={folder} value={folder}>{folder}</option>)}
              </select></label>
              <label className="field"><span>Media</span><select value={syncKinds} onChange={(event) => setSyncKinds(event.target.value as SyncKinds)}>
                <option value="all">Images and videos</option><option value="images">Images</option><option value="videos">Videos</option>
              </select></label>
            </fieldset>
            {foldersLoading && <p className="fieldHint">Looking for bookmark folders…</p>}
            {foldersError && <p className="fieldHint">Bookmark folders are unavailable. You can still sync all bookmarks.</p>}
            <fieldset className="syncLimit" disabled={syncing}>
              <label className="field"><span>Item limit</span><input type="number" min={0} max={MAX_SYNC_BATCH} step={1}
                value={syncBatch} aria-label="Item limit (0 for all bookmarks)" onChange={(event) => {
                  const n = Number(event.target.value);
                  if (Number.isFinite(n)) setSyncBatch(Math.max(0, Math.min(MAX_SYNC_BATCH, Math.floor(n))));
                }} /></label>
              <div className="syncLimit__presets" role="group" aria-label="Item limit presets">
                {SYNC_BATCH_OPTIONS.map((n) => <button key={n} type="button" className="button button--quiet"
                  aria-pressed={syncBatch === n} onClick={() => setSyncBatch(n)}>{n}</button>)}
                <button type="button" className="button button--quiet" aria-pressed={syncBatch === 0} onClick={() => setSyncBatch(0)}>All</button>
              </div>
            </fieldset>
            <details className="formDetails" open={syncFrom || syncTo ? true : undefined}>
              <summary>Filter by date posted</summary>
              <fieldset className="formColumns" disabled={syncing}>
                <label className="field"><span>From</span><input type="date" value={syncFrom} onChange={(event) => setSyncFrom(event.target.value)} /></label>
                <label className="field"><span>Through</span><input type="date" value={syncTo} onChange={(event) => setSyncTo(event.target.value)} /></label>
              </fieldset>
            </details>
            {(syncError || syncDatesInvalid) && <p className="inlineError" role="alert">{syncError ?? "Choose an end date on or after the start date."}</p>}
            <div className="dialog__actions">
              <button type="button" className="button" onClick={() => setSyncOpen(false)}>{syncing ? "Keep browsing" : "Cancel"}</button>
              <button type="submit" className="button button--primary" disabled={syncing || syncDatesInvalid}>
                <Icon name="sync" size={17} /> {syncing ? "Syncing…" : "Start sync"}
              </button>
            </div>
          </form>
        </Modal>
      )}

      {shortcutsOpen && (
        <Modal label="Keyboard shortcuts" onClose={() => setShortcutsOpen(false)}>
          <DialogHeader title="Keyboard shortcuts" onClose={() => setShortcutsOpen(false)} />
          <dl className="shortcuts">
            <div><dt>Search this view</dt><dd><kbd>Ctrl</kbd> <kbd>K</kbd></dd></div>
            <div><dt>Save a link to this board or library</dt><dd><kbd>Ctrl</kbd> <kbd>V</kbd></dd></div>
            <div><dt>Move between references in the library</dt><dd><kbd>←</kbd> <kbd>↑</kbd> <kbd>↓</kbd> <kbd>→</kbd></dd></div>
            <div><dt>Open focused reference</dt><dd><kbd>Space</kbd> or <kbd>Enter</kbd></dd></div>
            <div><dt>Toggle focused reference</dt><dd><kbd>Ctrl</kbd> <kbd>Space</kbd></dd></div>
            <div><dt>Select all shown references, with one focused</dt><dd><kbd>Ctrl</kbd> <kbd>A</kbd></dd></div>
            <div><dt>Toggle a reference in the selection</dt><dd><kbd>Ctrl</kbd> + click</dd></div>
            <div><dt>Select a range of references</dt><dd><kbd>Shift</kbd> + click</dd></div>
            <div><dt>Move the focused board up or down</dt><dd><kbd>Alt</kbd> <kbd>↑</kbd> <kbd>↓</kbd></dd></div>
            <div><dt>Previous / next reference in the viewer</dt><dd><kbd>←</kbd> <kbd>→</kbd></dd></div>
            <div><dt>Previous / next video frame</dt><dd><kbd>W</kbd> <kbd>E</kbd></dd></div>
            <div><dt>Save a video snapshot</dt><dd><kbd>Shift</kbd> <kbd>S</kbd></dd></div>
            <div><dt>Go back or close a dialog</dt><dd><kbd>Esc</kbd></dd></div>
          </dl>
        </Modal>
      )}

      {selected.size > 0 && (
        <div className="tray" role="group" aria-label="Selected references">
          <span className="tray__count" role="status">
            <Icon name="check" size={15} /> {selected.size} selected
          </span>
          <button type="button" className="button button--primary" onClick={() => openBoardPicker()}>
            <Icon name="folder" size={16} /> Add to board
          </button>
          <button type="button" className="button" onClick={() => void copyLinks(sortedAssets.filter((asset) => selected.has(asset.id)))}>
            <Icon name={linksCopied ? "check" : "copy"} size={16} /> {linksCopied ? "Copied" : "Copy links"}
          </button>
          <Popover label="More selection actions" position="above" trigger={<><Icon name="more" size={16} /><span>More</span></>}>
            {(close) => <>
              {activeBoard && boards.length > 1 && <button type="button" className="popover__option"
                onClick={() => { close(); openBoardPicker(activeBoard); }}><Icon name="folder" size={16} /> Move to another board</button>}
              {activeBoard && <button type="button" className="popover__option"
                onClick={() => { close(); void removeSelectionFromBoard(); }}><Icon name="archive" size={16} /> Remove from this board</button>}
              <button type="button" className="popover__option" disabled={openboardBusy}
                onClick={() => { close(); showOpenboard([...selected]); }}><Icon name="external" size={16} /> Send to Openboard</button>
              {selectedLinked.length > 0 && <button type="button" className="popover__option" disabled={downloading.size > 0}
                onClick={() => { close(); void runDownload(selectedLinked); }}>
                <Icon name="download" size={16} /> {downloading.size > 0 ? "Downloading…" : `Download ${selectedLinked.length}`}
              </button>}
              <div className="popover__divider" />
              <button type="button" className="popover__option popover__option--danger"
                onClick={() => { close(); requestDelete(assets.filter((asset) => selected.has(asset.id))); }}>
                <Icon name="trash" size={16} /> Delete from library…
              </button>
            </>}
          </Popover>
          <button type="button" className="button button--quiet tray__clear" onClick={clearSelection}>
            Clear
          </button>
          {canShowTip("selection") && <FeatureHint tip="selection" onDismiss={dismissTip}>Use <kbd>Ctrl</kbd>-click to select separate references and <kbd>Shift</kbd>-click for a range. Add the selection to a board from here, or use Copy links to share it.</FeatureHint>}
        </div>
      )}

      {dragging && (
        <div className="dropzone">
          <p><Icon name="plus" size={21} /> {captureBoard ? `Drop to add to ${captureBoard.name}` : "Drop to add to the library"}</p>
        </div>
      )}

      {viewing && (
        <Modal label={viewing.originalName ?? "Reference viewer"} className="player"
          onClose={() => {
            if (clipOpen) closeClipEditor();
            else if (!document.fullscreenElement) void closeViewer();
          }}>
          <div className={`player__frame${clipOpen ? " player__frame--clipping" : ""}`} ref={viewerFrame}>
            <header className="player__header">
              <span className="player__kind"><Icon name={viewing.kind === "video" ? "video" : "image"} size={19} /></span>
              <div className="player__identity">
                <h2 title={viewing.originalName ?? viewing.hash}>{viewing.originalName ?? viewing.hash.slice(0, 12)}</h2>
                <div className="player__details">
                  {viewing.width > 0 && viewing.height > 0 && <span>{viewing.width} × {viewing.height}</span>}
                  <span>{viewing.clipSourceAssetId !== null ? "Virtual clip" : viewing.state === "linked" ? "Linked reference" : viewing.ext.toUpperCase()}</span>
                  {viewing.sourceUrl && <button type="button" className="player__source" onClick={() => void openUrl(viewing.sourceUrl!)}>
                    {sourceLabel(viewing.sourceUrl) ?? "Source"} <Icon name="external" size={13} />
                  </button>}
                  {viewing.sourceUrl && <button type="button" className="player__source" onClick={() => void copyLinks([viewing], false)}>
                    {linksCopied ? "Link copied" : "Copy link"} <Icon name={linksCopied ? "check" : "copy"} size={13} />
                  </button>}
                  {(viewing.state === "local" || viewing.clipSourceAssetId !== null) && <button type="button" className="player__source" title="Open the folder where this file is saved"
                    onClick={() => { setError(null); void showInFolder(viewing.id).catch((e) => setError(String(e))); }}>
                    Show in folder <Icon name="folder" size={13} />
                  </button>}
                </div>
              </div>
              {viewerIndex >= 0 && <span className="player__index" aria-label={`Reference ${viewerIndex + 1} of ${referenceCount}`}>
                {viewerIndex + 1} <span>/</span> {referenceCount}
              </span>}
              <button type="button" className="iconButton player__fullscreen" onClick={() => void toggleViewerFullscreen()}
                aria-label={viewerFullscreen ? "Exit full screen" : "View full screen"}
                title={viewerFullscreen ? "Exit full screen" : "Full screen"}>
                <Icon name={viewerFullscreen ? "fullscreenExit" : "fullscreen"} />
              </button>
              <button type="button" className="iconButton" data-autofocus aria-label="Close viewer" title="Close viewer (Esc)" onClick={() => void closeViewer()}>
                <Icon name="close" size={21} />
              </button>
            </header>

            <div className="player__stage">
              {referenceCount > 1 && !clipOpen && (
                <button type="button" className="player__nav player__nav--previous" aria-label="Previous reference"
                  title="Previous reference (Left arrow)" onClick={() => stepViewer(-1)}><Icon name="left" size={22} /></button>
              )}
              <div className="player__display">
                {viewing.localPath && !viewing.sourceAvailable ? (
                  <div className="player__fallback">
                    <img className="player__poster" src={thumbUrl(viewing)} alt="" />
                    <strong>Original file unavailable</strong>
                    <p>Connect the drive it’s on, or point Burrow to its new location.</p>
                    <button type="button" className="button button--primary" disabled={locatingFile} onClick={() => void locateOriginal(viewing)}>
                      <Icon name="folder" size={16} /> {locatingFile ? "Locating…" : "Locate file"}
                    </button>
                  </div>
                ) : viewing.kind === "image" ? (
                  <img className="player__image" src={viewing.state === "local" ? blobUrl(viewing) : thumbUrl(viewing)} alt={viewing.originalName ?? "Reference"} />
                ) : !playbackFailed && playbackUrl(viewing, videoQualityUrl) ? (
                    <video
                      // X links use Burrow's range-aware protocol; other links stream
                      // from their host and local videos play off disk.
                      crossOrigin={viewing.state === "linked" ? "anonymous" : undefined}
                    src={adaptiveVimeo(viewing) ? undefined : playbackUrl(viewing, videoQualityUrl) ?? undefined}
                      ref={viewerVideo}
                      poster={thumbUrl(viewing)}
                      controls
                      autoPlay
                      onLoadedMetadata={(event) => {
                        const video = event.currentTarget;
                        // Whether a file plays depends on its codecs, not its extension.
                        // One with an unsupported picture plays its sound without an error.
                        if (viewing.state !== "linked" && video.videoWidth === 0) {
                          setPlaybackFailed(true);
                          return;
                        }
                        const duration = Number.isFinite(video.duration)
                          ? Math.round(video.duration * 1000)
                          : (viewing.durationMs ?? 0);
                        const start = viewing.clipStartMs ?? 0;
                        const end = viewing.clipEndMs ?? duration;
                        setViewerDurationMs(duration);
                        setViewerPositionMs(start);
                        setClipStartMs(start);
                        setClipEndMs(end);
                        if (start > 0 && Math.abs(video.currentTime * 1000 - start) > 5) {
                          video.currentTime = start / 1000;
                        }
                      }}
                      onLoadedData={(event) => watchVideoFrames(event.currentTarget)}
                      onTimeUpdate={(event) => {
                        const video = event.currentTarget;
                        const position = Math.round(video.currentTime * 1000);
                        setViewerPositionMs(position);
                        const rangeStart = viewing.clipStartMs ?? (clipPreviewing ? clipStartMs : null);
                        const rangeEnd = viewing.clipEndMs ?? (clipPreviewing ? clipEndMs : null);
                        if (rangeStart !== null && position < rangeStart - 5) {
                          video.currentTime = rangeStart / 1000;
                        } else if (rangeEnd !== null && position >= rangeEnd - 5) {
                          video.pause();
                          const finalPosition = Math.max(
                            rangeStart ?? 0,
                            rangeEnd - Math.max(10, Math.round(frameDurationSeconds.current * 1000)),
                          );
                          video.currentTime = finalPosition / 1000;
                          setViewerPositionMs(finalPosition);
                          setClipPreviewing(false);
                        }
                      }}
                      onPlay={(event) => {
                        const video = event.currentTarget;
                        const rangeStart = viewing.clipStartMs ?? (clipPreviewing ? clipStartMs : 0);
                        const rangeEnd = viewing.clipEndMs ?? (clipPreviewing ? clipEndMs : null);
                        if (rangeEnd !== null && video.currentTime * 1000 >= rangeEnd - 5) {
                          video.currentTime = rangeStart / 1000;
                        }
                      }}
                      onError={() => setPlaybackFailed(true)}
                    />
                ) : (
                  <div className="player__fallback">
                    <img className="player__poster" src={thumbUrl(viewing)} alt="" />
                    <strong>{viewing.state === "linked" ? "Video couldn’t stream" : "Video can’t play in Burrow"}</strong>
                    <p>{viewing.state === "linked" ? "The source may be unavailable. Try opening the original post." : "Open the original in your default video player."}</p>
                    {viewing.state === "linked" && viewing.sourceUrl ? (
                      <button type="button" className="button" onClick={() => void openUrl(viewing.sourceUrl!)}>
                        Open source <Icon name="external" size={15} />
                      </button>
                    ) : viewing.state === "local" ? (
                      <button type="button" className="button" onClick={() => void (viewing.localPath ? openLocalSource(viewing.id) : openPath(viewing.blobPath)).catch((e) => setError(String(e)))}>
                        Open in default player <Icon name="external" size={15} />
                      </button>
                    ) : null}
                  </div>
                )}
              </div>
              {referenceCount > 1 && !clipOpen && (
                <button type="button" className="player__nav player__nav--next" aria-label="Next reference"
                  title="Next reference (Right arrow)" onClick={() => stepViewer(1)}><Icon name="right" size={22} /></button>
              )}
            </div>

            {(error || viewerMessage || (notice?.downloaded !== undefined && notice.failed.length > 0)) && (
              <div className={`player__message${error || !viewerMessage ? " player__message--error" : ""}`} role={error ? "alert" : "status"}>
                <Icon name={error || !viewerMessage ? "warning" : "check"} size={17} />
                <span>{error ?? viewerMessage ?? notice?.failed[0]?.reason}</span>
                <button type="button" className="iconButton" aria-label="Dismiss viewer message" onClick={() => {
                  setError(null); setViewerMessage(null);
                  if (notice?.downloaded !== undefined && notice.failed.length) setNotice(null);
                }}><Icon name="close" size={15} /></button>
              </div>
            )}

            {clipOpen && viewing.kind === "video" && viewing.sourceAvailable !== false && (
              <section className="player__clipEditor" aria-label="Clip editor">
                <div className="clip__heading">
                  <div><h3>{viewing.state === "linked" ? "Trim linked video" : "Trim video"}</h3>
                    <span>Clip length <strong>{formatFrameTime(clipEndMs - clipStartMs)}</strong></span></div>
                  <button type="button" className="button button--quiet" onClick={closeClipEditor}><Icon name="left" size={16} /> Back to viewer</button>
                </div>
                <div className="clip__body">
                  <div className="clip__range">
                    <label htmlFor="clip-in">In <output>{formatFrameTime(clipStartMs)}</output></label>
                    <input id="clip-in" type="range" min={0} max={Math.max(0, clipEndMs - 10)} step={1} value={clipStartMs}
                      aria-valuetext={formatFrameTime(clipStartMs)} onChange={(event) => {
                        setClipPreviewing(false); setClipStartMs(Number(event.target.value));
                      }} />
                    <button type="button" className="button button--quiet" aria-label="Set in point at playhead" onClick={() => {
                      setClipPreviewing(false); setClipStartMs(Math.max(0, Math.min(viewerPositionMs, clipEndMs - 10)));
                    }}>Use playhead</button>
                    <button type="button" className="button" aria-label="Set in point to start of video" onClick={() => { setClipPreviewing(false); setClipStartMs(0); }}>Start</button>
                  </div>
                  <div className="clip__range">
                    <label htmlFor="clip-out">Out <output>{formatFrameTime(clipEndMs)}</output></label>
                    <input id="clip-out" type="range" min={Math.min(viewerDurationMs, clipStartMs + 10)} max={viewerDurationMs} step={1} value={clipEndMs}
                      aria-valuetext={formatFrameTime(clipEndMs)} onChange={(event) => {
                        setClipPreviewing(false); setClipEndMs(Number(event.target.value));
                      }} />
                    <button type="button" className="button button--quiet" aria-label="Set out point at playhead" onClick={() => {
                      setClipPreviewing(false); setClipEndMs(Math.min(viewerDurationMs, Math.max(viewerPositionMs, clipStartMs + 10)));
                    }}>Use playhead</button>
                    <button type="button" className="button" aria-label="Set out point to end of video" onClick={() => {
                      setClipPreviewing(false); setClipEndMs(viewerDurationMs);
                    }}>End</button>
                  </div>
                  <div className="clip__options">
                    <label className="field"><span>Clip name <small>(optional)</small></span>
                      <input type="text" value={clipName} maxLength={160} onChange={(event) => setClipName(event.target.value)} placeholder="Name this clip" />
                    </label>
                    {viewing.state === "local" && (
                      <label className="field"><span>Cut mode</span>
                        <select value={clipPrecise ? "precise" : "fast"} onChange={(event) => setClipPrecise(event.target.value === "precise")}>
                          <option value="precise">Precise cut</option><option value="fast">Fast cut (nearest keyframe)</option>
                        </select>
                      </label>
                    )}
                  </div>
                </div>
                <div className="clip__footer">
                  {viewing.state === "linked" && <span>Plays from the original source.</span>}
                  <button type="button" className="button" disabled={creatingClip || clipEndMs <= clipStartMs}
                    onClick={() => {
                      const video = viewerVideo.current;
                      if (!video) return;
                      setClipPreviewing(true);
                      video.currentTime = clipStartMs / 1000;
                      void video.play().catch(() => setClipPreviewing(false));
                    }}><Icon name="play" size={15} /> Preview range</button>
                  <button type="button" className="button button--primary" disabled={creatingClip || clipEndMs <= clipStartMs}
                    onClick={() => void saveVideoClip()}>
                    {creatingClip ? viewing.state === "linked" ? "Saving…" : "Rendering…" : viewing.state === "linked" ? "Save virtual clip" : "Render MP4"}
                  </button>
                </div>
              </section>
            )}

            {!clipOpen && canShowTip(viewing.kind === "video" ? "video" : "viewer") && (
              <FeatureHint tip={viewing.kind === "video" ? "video" : "viewer"} onDismiss={dismissTip}>
                {viewing.kind === "video" ? <><kbd>W</kbd> / <kbd>E</kbd> step a frame. <kbd>Shift + S</kbd> saves the video frame; Clip keeps a selected range.</>
                  : <>Use the arrow keys to browse references. Copy link and Show in folder are at the top, when a reference has them.</>}
              </FeatureHint>
            )}
            <footer className="player__toolbar">
              {viewing.kind === "video" && !playbackFailed &&
                (!viewing.localPath || viewing.sourceAvailable) && (
                <div className="player__tools">
                  <span className="player__time" aria-label="Current playhead position">{formatFrameTime(viewerPositionMs)}</span>
                  <div className="player__frames" role="group" aria-label="Frame stepping">
                    <button type="button" className="iconButton" onClick={() => scrubFrame(-1)} aria-label="Previous frame" aria-keyshortcuts="W" title="Previous frame (W)">
                      <Icon name="frameBack" size={17} />
                    </button>
                    <button type="button" className="iconButton" onClick={() => scrubFrame(1)} aria-label="Next frame" aria-keyshortcuts="E" title="Next frame (E)">
                      <Icon name="frameNext" size={17} />
                    </button>
                  </div>
                  <button type="button" className="button button--quiet" disabled={capturingFrame} onClick={() => void takeVideoSnapshot()}
                    aria-keyshortcuts="Shift+S" aria-label="Snapshot" title="Save current frame (Shift + S)">
                    <Icon name="camera" size={17} /><span>{capturingFrame ? "Saving…" : "Snapshot"}</span>
                  </button>
                  {viewing.clipSourceAssetId === null && !clipOpen && (
                    <button type="button" className="button button--quiet" onClick={openClipEditor} title="Choose the part of the video to keep">
                      <Icon name="scissors" size={17} /> Clip
                    </button>
                  )}
                </div>
              )}
              <div className="player__tools player__tools--end">
                <button type="button" className="button button--quiet" disabled={openboardBusy} onClick={() => showOpenboard([viewing.id])}
                  title="Add this reference to an Openboard board"><Icon name="external" size={16} /> Openboard</button>
                {adaptiveVimeo(viewing) && vimeoLevels.length > 0 && (
                  <select className="player__quality" aria-label="Vimeo streaming quality" value={vimeoLevel}
                    onChange={(event) => {
                      const level = Number(event.target.value);
                      setVimeoLevel(level);
                      if (vimeoPlayer.current) {
                        vimeoPlayer.current.autoLevelCapping = level < 0
                          ? Math.max(0, vimeoPlayer.current.levels.reduce((last, item, index) => item.height <= 720 ? index : last, -1)) : -1;
                        vimeoPlayer.current.currentLevel = level;
                      }
                    }}>
                    <option value={-1}>Auto (up to 720p)</option>
                    {vimeoLevels.map((level) => <option value={level.index} key={level.index}>{level.label}</option>)}
                  </select>
                )}
                {viewing.kind === "video" && viewing.state === "linked" && sourceLabel(viewing.sourceUrl) === "X" && (
                  <select className="player__quality" value={videoQualityUrl ?? ""} disabled={qualitiesLoading || videoQualities.length === 0}
                    onChange={(event) => { setPlaybackFailed(false); setVideoQualityUrl(event.target.value || null); }}
                    aria-label="Streaming quality" title={qualityError ?? "Change streaming quality"}>
                    {videoQualities.length ? videoQualities.map((quality) => <option value={quality.url} key={quality.url}>{quality.label}</option>)
                      : <option value="">{qualitiesLoading ? "Loading quality…" : "Auto quality"}</option>}
                  </select>
                )}
                {viewing.state === "linked" && viewing.clipSourceAssetId === null && (
                  <button type="button" className="button button--quiet" disabled={downloading.size > 0}
                    title={isMusicSource(viewing.sourceUrl) ? "Save cover artwork" : "Save for offline use"}
                    onClick={() => void downloadAndPlay(viewing)}>
                    <Icon name="download" size={17} /> {downloading.has(viewing.id) ? "Downloading…" : isMusicSource(viewing.sourceUrl) ? "Save artwork" : "Download"}
                  </button>
                )}
                {viewing.localPath && viewing.sourceAvailable && (
                  <button type="button" className="iconButton" disabled={locatingFile} aria-label="Locate original file"
                    title={`Locate original: ${originalPathLabel(viewing.localPath)}`} onClick={() => void locateOriginal(viewing)}>
                    <Icon name="link" size={17} />
                  </button>
                )}
                <button type="button" className="iconButton iconButton--danger" aria-label="Delete reference" title="Delete reference"
                  onClick={() => { viewerVideo.current?.pause(); requestDelete([viewing], true); }}>
                  <Icon name="trash" size={17} />
                </button>
              </div>
            </footer>
          </div>
        </Modal>
      )}

      {openboardTargets !== null && (
        <Modal label={openboardTargets.length ? "Send to Openboard" : "Openboard connection"} onClose={() => setOpenboardTargets(null)}>
          <DialogHeader title={openboardTargets.length ? "Send to Openboard" : "Openboard connection"}
            description={openboardTargets.length ? `Add ${openboardTargets.length} selected reference${openboardTargets.length === 1 ? "" : "s"} to a board on this computer.` : "Connect once, then send references from the viewer or a selection, or browse this library inside Openboard."}
            onClose={() => setOpenboardTargets(null)} />
          <div className="dialog__form">
            {!openboardConnection && openboardBusy ? <p className="fieldHint" role="status">Checking Openboard…</p>
            : openboardConnection?.paired && !openboardConnection.connected && !openboardNewCode ? (
              <div className="openboardForm">
                <p className="fieldHint" role="status">{openboardBusy && !openboardConnection.running ? "Opening Openboard…" : openboardConnection.detail}</p>
                <button type="button" className="button button--primary" data-autofocus disabled={openboardBusy} onClick={() => void checkOpenboard(openOpenboard)}>
                  {openboardBusy ? "Connecting…" : openboardConnection.running ? "Try again" : "Open Openboard"}
                </button>
                <button type="button" className="button button--quiet" disabled={openboardBusy} onClick={() => setOpenboardNewCode(true)}>Connect with a new code</button>
              </div>
            ) : !openboardConnection?.connected ? (
              <form className="openboardForm" onSubmit={(event) => { event.preventDefault(); void connectOpenboard(); }}>
                <p className="fieldHint">{!openboardNewCode && openboardConnection?.detail || "In Openboard, open Tools & settings, choose Connect Burrow, and generate a connection code."}</p>
                <label className="field"><span>Connection code</span><input value={openboardCode} data-autofocus
                  onChange={(event) => setOpenboardCode(event.target.value)} spellCheck={false} autoComplete="off" maxLength={24}
                  placeholder="Paste the code from Openboard" disabled={openboardBusy} /></label>
                <details className="formDetails"><summary>Connection settings</summary>
                  <label className="field"><span>Local Openboard port</span>
                    <input type="number" value={openboardPort} min={1} max={65535}
                      onChange={(event) => setOpenboardPort(Number(event.target.value))} disabled={openboardBusy} /></label>
                </details>
                <button type="submit" className="button button--primary" disabled={openboardBusy || !/^[a-f0-9]{24}$/i.test(openboardCode.trim()) || openboardPort < 1 || openboardPort > 65535}>
                  {openboardBusy ? "Connecting…" : "Connect"}
                </button>
              </form>
            ) : (
              <>
                <p className="fieldHint"><Icon name="check" size={14} /> Connected to Openboard on this computer.</p>
                {openboardTargets.length > 0 && (
                  <>
                    <label className="field"><span>Destination board</span>
                      <select value={openboardChoice} onChange={(event) => setOpenboardChoice(event.target.value)} disabled={openboardBusy}>
                        {openboardList.length ? openboardList.map((board) => <option value={board.id} key={board.id}>{board.title}</option>)
                          : <option value="">Create a board in Openboard first</option>}
                      </select>
                    </label>
                    <label className="openboardCopy"><input type="checkbox" checked={openboardCopy}
                      onChange={(event) => setOpenboardCopy(event.target.checked)} disabled={openboardBusy} />
                      <span><strong>Keep independent copies of local files</strong><small>Off uses the existing file. If you delete it from Burrow, Openboard may need it relinked.</small></span>
                    </label>
                    <p className="fieldHint">Online references stay as source links. Virtual clip ranges travel with them; X and Instagram’s embedded posts may still show the full video.</p>
                  </>
                )}
              </>
            )}
            {openboardError && <p className="inlineError" role="alert">{openboardError}</p>}
            {openboardMessage && <p className="fieldHint" role="status">{openboardMessage}</p>}
            <div className="dialog__actions">
              {openboardConnection?.connected && <button type="button" className="button button--dangerText dialog__secondary" disabled={openboardBusy}
                onClick={async () => {
                  setOpenboardBusy(true); setOpenboardError(null);
                  try { await disconnectOpenboard(); setOpenboardConnection(null); setOpenboardList([]); }
                  catch(e) { setOpenboardError(String(e)); } finally { setOpenboardBusy(false); }
                }}>Disconnect</button>}
              <button type="button" className="button" onClick={() => setOpenboardTargets(null)}>{openboardBusy ? "Keep browsing" : "Close"}</button>
              {openboardConnection?.connected && openboardTargets.length > 0 && <button type="button" className="button button--primary"
                disabled={openboardBusy || !openboardChoice || openboardTargets.length > 100} onClick={() => void sendOpenboard()}>
                {openboardBusy ? "Sending…" : "Send to board"}
              </button>}
            </div>
            {openboardTargets.length > 100 && <p className="inlineError">Send up to 100 references at a time.</p>}
          </div>
        </Modal>
      )}

      {confirmation && (
        <Modal label={confirmation.title} onClose={() => setConfirmation(null)}>
          <DialogHeader title={confirmation.title} description={confirmation.detail} onClose={() => setConfirmation(null)} />
          {confirmation.extra && <p className="dialog__bodyText">{confirmation.extra}</p>}
          <div className="dialog__actions dialog__actions--standalone">
            <button type="button" className="button" data-autofocus onClick={() => setConfirmation(null)}>Cancel</button>
            <button type="button" className={`button ${confirmation.danger ? "button--danger" : "button--primary"}`} onClick={() => void runConfirmation()}>
              {confirmation.action}
            </button>
          </div>
        </Modal>
      )}
    </div>
  );
}
