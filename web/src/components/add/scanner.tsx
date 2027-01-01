// The camera, reading barcodes (design: "Add · 1 scan the barcode", "Add ·
// no camera"). It uses the browser's own BarcodeDetector where it reads
// retail barcodes, and otherwise ZXing's, compiled to WebAssembly and served
// with the app (`barcode-detector`), since Safari and Firefox have none.
// Cameras need a secure page: HTTPS, or localhost.

import type { ScannerTorch } from "kumimono";
import { Flashlight } from "lucide-react";
import { type RefObject, useEffect, useRef, useState } from "react";

/** The barcodes on the back of a CD case. */
const formats = ["ean_13", "ean_8", "upc_a", "upc_e"];

/** How often to look at the picture, in ms. */
const interval = 150;

type Detector = { detect: (source: HTMLVideoElement) => Promise<{ rawValue: string }[]> };

/** The browser's BarcodeDetector if it reads EAN-13, else ZXing's. */
async function makeDetector(): Promise<Detector> {
  const native = (globalThis as { BarcodeDetector?: BarcodeDetectorClass }).BarcodeDetector;
  if (native) {
    try {
      const supported = await native.getSupportedFormats();
      if (supported.includes("ean_13")) return new native({ formats: formats.filter((f) => supported.includes(f)) });
    } catch {
      // Not usable after all: ZXing's below.
    }
  }
  const [{ BarcodeDetector, prepareZXingModule }, { default: wasm }] = await Promise.all([
    import("barcode-detector/ponyfill"),
    import("zxing-wasm/reader/zxing_reader.wasm?url"),
  ]);
  prepareZXingModule({
    overrides: { locateFile: (path: string, prefix: string) => (path.endsWith(".wasm") ? wasm : prefix + path) },
  });
  return new BarcodeDetector({ formats: formats as never });
}

type BarcodeDetectorClass = {
  new (options: { formats: string[] }): Detector;
  getSupportedFormats: () => Promise<string[]>;
};

export type CameraProblem = "blocked" | "none" | "insecure";

/**
 * The camera, for the Kit's `Scanner` to show: while `on`, it calls
 * `onDetected` with the first barcode it reads, then stops. `problem` says
 * why there is no picture, and `retry` tries again.
 */
export function useCamera(
  on: boolean,
  onDetected: (barcode: string) => void,
): {
  stream: MediaStream | null;
  videoRef: RefObject<HTMLVideoElement | null>;
  torch?: ScannerTorch;
  problem: CameraProblem | null;
  retry: () => void;
} {
  const video = useRef<HTMLVideoElement>(null);
  const [stream, setStream] = useState<MediaStream | null>(null);
  const [torch, setTorch] = useState(false);
  const [problem, setProblem] = useState<CameraProblem | null>(null);
  const detected = useRef(onDetected);
  detected.current = onDetected;
  const running = on && !problem;

  useEffect(() => {
    if (!running) return;
    let stopped = false;
    let stream: MediaStream | undefined;
    let timer: ReturnType<typeof setTimeout> | undefined;

    async function start() {
      if (!window.isSecureContext || !navigator.mediaDevices?.getUserMedia) {
        setProblem(window.isSecureContext ? "none" : "insecure");
        return;
      }
      try {
        stream = await navigator.mediaDevices.getUserMedia({
          video: { facingMode: { ideal: "environment" }, width: { ideal: 1280 }, height: { ideal: 720 } },
          audio: false,
        });
      } catch (error) {
        const name = error instanceof DOMException ? error.name : "";
        if (!stopped) setProblem(name === "NotAllowedError" || name === "SecurityError" ? "blocked" : "none");
        return;
      }
      if (stopped) {
        stream.getTracks().forEach((t) => t.stop());
        return;
      }
      setStream(stream);
      const detector = await makeDetector();
      const look = async () => {
        if (stopped || !video.current) return;
        if (video.current.readyState >= 2) {
          try {
            const [found] = await detector.detect(video.current);
            const digits = found?.rawValue.replace(/\D/g, "");
            if (digits && !stopped) {
              stopped = true;
              stream?.getTracks().forEach((t) => t.stop());
              detected.current(digits);
              return;
            }
          } catch {
            // A frame it couldn't read: try the next.
          }
        }
        timer = setTimeout(() => void look(), interval);
      };
      void look();
    }

    void start();
    return () => {
      stopped = true;
      clearTimeout(timer);
      stream?.getTracks().forEach((t) => t.stop());
      setStream(null);
      setTorch(false);
    };
  }, [running]);

  const track = stream?.getVideoTracks()[0];
  const torchable = !!track && "torch" in ((track.getCapabilities?.() ?? {}) as object);
  const switchTorch = (on: boolean) =>
    void track
      ?.applyConstraints({ advanced: [{ torch: on } as MediaTrackConstraintSet] })
      .then(() => setTorch(on))
      .catch(() => {});

  return {
    stream,
    videoRef: video,
    torch: torchable ? { icon: Flashlight, on: torch, onChange: switchTorch } : undefined,
    problem,
    retry: () => setProblem(null),
  };
}
