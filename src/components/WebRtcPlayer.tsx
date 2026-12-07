import { useEffect, useRef, useState } from "react";
import { api } from "../lib/api";

interface Props {
  slug: string;
  muted?: boolean;
  className?: string;
}

/** Si en este tiempo no llega el video, se corta y se vuelve a intentar: la
 *  conexión puede quedarse "buscando" para siempre sin fallar (go2rtc
 *  trabado, red que se cayó a medias). */
const CONNECT_TIMEOUT_MS = 12000;

/**
 * Reproductor WebRTC contra el go2rtc local, negociado por WHEP.
 *
 *   1. Frontend crea RTCPeerConnection y un offer SDP.
 *   2. Le pasa el offer a Rust (`webrtc_offer`), que hace el POST a
 *      go2rtc en /api/webrtc?src=<slug>. No se hace fetch desde aquí:
 *      go2rtc no manda cabeceras CORS y el WebView bloquearía la petición.
 *   3. Rust devuelve el answer SDP de go2rtc.
 *   4. Conexión establecida → frames vía UDP, latencia 80-150ms en LAN.
 *
 * Sin sonido por omisión: el sonido de la cámara en la cabina no sirve y
 * puede acoplarse con los micrófonos.
 */
export function WebRtcPlayer({ slug, muted = true, className }: Props) {
  const videoRef = useRef<HTMLVideoElement>(null);
  const pcRef = useRef<RTCPeerConnection | null>(null);
  const [status, setStatus] = useState<"connecting" | "live" | "error">("connecting");
  const [retryCount, setRetryCount] = useState(0);

  useEffect(() => {
    let cancelled = false;
    let failed = false;
    let retryTimeout: ReturnType<typeof setTimeout> | undefined;
    let connectTimeout: ReturnType<typeof setTimeout> | undefined;

    const cleanup = () => {
      pcRef.current?.close();
      pcRef.current = null;
      const v = videoRef.current;
      if (v) {
        v.srcObject = null;
      }
      if (retryTimeout) clearTimeout(retryTimeout);
      if (connectTimeout) clearTimeout(connectTimeout);
    };

    // Una sola vez por intento: muestra el aviso y programa el siguiente.
    const fail = () => {
      if (cancelled || failed) return;
      failed = true;
      if (connectTimeout) clearTimeout(connectTimeout);
      setStatus("error");
      const delay = Math.min(2000 * Math.pow(1.5, retryCount), 30000);
      retryTimeout = setTimeout(() => setRetryCount((c) => c + 1), delay);
    };

    const connect = async () => {
      try {
        // En los reintentos el aviso de "no llega" se queda hasta que llegue.
        if (retryCount === 0) setStatus("connecting");
        connectTimeout = setTimeout(fail, CONNECT_TIMEOUT_MS);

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
            if (connectTimeout) clearTimeout(connectTimeout);
            if (!cancelled && !failed) setStatus("live");
          } else if (state === "failed" || state === "disconnected" || state === "closed") {
            fail();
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
        fail();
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
          <span>Conectando…</span>
        </div>
      )}
      {status === "error" && (
        <div className="webrtc-overlay webrtc-overlay--error">
          <span>No llega el video de esta cámara</span>
          <small>Revisa que esté encendida y conectada. Se vuelve a intentar sola.</small>
        </div>
      )}
    </div>
  );
}
