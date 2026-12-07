import { useEffect, useRef, useState } from "react";
import { api } from "../lib/api";

interface Props {
  slug: string;
  muted?: boolean;
  className?: string;
}

/**
 * Reproductor WebRTC contra el go2rtc local, negociado por WHEP.
 *
 *   1. Frontend crea RTCPeerConnection y un offer SDP.
 *   2. Le pasa el offer a Rust (`webrtc_offer`), que hace el POST a
 *      go2rtc en /api/webrtc?src=<slug>. No se hace fetch desde aquí:
 *      go2rtc no manda cabeceras CORS y el WebView bloquearía la petición.
 *   3. Rust devuelve el answer SDP de go2rtc.
 *   4. Conexión establecida → frames vía UDP, latencia 80-150ms en LAN.
 */
export function WebRtcPlayer({ slug, muted = true, className }: Props) {
  const videoRef = useRef<HTMLVideoElement>(null);
  const pcRef = useRef<RTCPeerConnection | null>(null);
  const [status, setStatus] = useState<"connecting" | "live" | "error">("connecting");
  const [retryCount, setRetryCount] = useState(0);

  useEffect(() => {
    let cancelled = false;
    let retryTimeout: ReturnType<typeof setTimeout> | undefined;

    const cleanup = () => {
      pcRef.current?.close();
      pcRef.current = null;
      const v = videoRef.current;
      if (v) {
        v.srcObject = null;
      }
      if (retryTimeout) clearTimeout(retryTimeout);
    };

    const connect = async () => {
      try {
        setStatus("connecting");

        const pc = new RTCPeerConnection({
          // Sin STUN: estamos en LAN, no necesitamos NAT traversal.
          iceServers: [],
        });
        pcRef.current = pc;

        // Solo recibimos video y audio, no enviamos
        pc.addTransceiver("video", { direction: "recvonly" });
        pc.addTransceiver("audio", { direction: "recvonly" });

        pc.ontrack = (ev) => {
          if (cancelled) return;
          const v = videoRef.current;
          if (v && ev.streams[0]) {
            v.srcObject = ev.streams[0];
            v.play().catch(() => undefined);
          }
        };

        pc.oniceconnectionstatechange = () => {
          const state = pc.iceConnectionState;
          if (state === "connected" || state === "completed") {
            setStatus("live");
          } else if (state === "failed" || state === "disconnected" || state === "closed") {
            if (!cancelled) {
              setStatus("error");
              const delay = Math.min(2000 * Math.pow(1.5, retryCount), 30000);
              retryTimeout = setTimeout(() => {
                setRetryCount((c) => c + 1);
              }, delay);
            }
          }
        };

        // Crear offer y esperar gathering completo
        const offer = await pc.createOffer();
        await pc.setLocalDescription(offer);

        // Esperar a que termine el ICE gathering (máx 1s en LAN)
        await new Promise<void>((resolve) => {
          if (pc.iceGatheringState === "complete") {
            resolve();
            return;
          }
          const timeout = setTimeout(resolve, 1000);
          pc.onicegatheringstatechange = () => {
            if (pc.iceGatheringState === "complete") {
              clearTimeout(timeout);
              resolve();
            }
          };
        });

        if (cancelled) return;

        // Rust manda el offer a go2rtc y devuelve el answer
        const answerSdp = await api.webrtcOffer(slug, pc.localDescription?.sdp ?? "");
        if (cancelled) return;

        await pc.setRemoteDescription({ type: "answer", sdp: answerSdp });
      } catch (err) {
        console.error(`[WebRTC ${slug}]`, err);
        if (!cancelled) {
          setStatus("error");
          const delay = Math.min(2000 * Math.pow(1.5, retryCount), 30000);
          retryTimeout = setTimeout(() => {
            setRetryCount((c) => c + 1);
          }, delay);
        }
      }
    };

    connect();

    return () => {
      cancelled = true;
      cleanup();
    };
  }, [slug, retryCount]);

  return (
    <div className={`webrtc-wrap ${className ?? ""}`}>
      <video ref={videoRef} muted={muted} playsInline autoPlay />
      {status === "connecting" && (
        <div className="webrtc-overlay">
          <div className="spinner" />
          <span>Conectando...</span>
        </div>
      )}
      {status === "error" && (
        <div className="webrtc-overlay webrtc-overlay--error">
          <span>⚠ Sin señal</span>
          <small>Reintentando...</small>
        </div>
      )}
    </div>
  );
}
