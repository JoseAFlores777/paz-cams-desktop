import { useCallback, useRef, useState } from "react";
import type { PtzDirection } from "../types";

interface JoystickProps {
  disabled?: boolean;
  onMove: (
    direction: PtzDirection | null,
    panSpeed: number,
    tiltSpeed: number,
  ) => void;
  onRelease: () => void;
}

export function PtzJoystick({ disabled, onMove, onRelease }: JoystickProps) {
  const svgRef = useRef<SVGSVGElement>(null);
  const [knob, setKnob] = useState({ x: 100, y: 100 });
  const activeRef = useRef(false);
  const lastDirRef = useRef<PtzDirection | null>(null);
  const lastPanRef = useRef(0);
  const MAX_R = 60;
  const DEAD_ZONE = 0.25;

  const angleToDirection = (angle: number): PtzDirection => {
    const deg = (angle * 180) / Math.PI;
    const norm = (deg + 360) % 360;
    if (norm >= 337.5 || norm < 22.5) return "right";
    if (norm < 67.5) return "down_right";
    if (norm < 112.5) return "down";
    if (norm < 157.5) return "down_left";
    if (norm < 202.5) return "left";
    if (norm < 247.5) return "up_left";
    if (norm < 292.5) return "up";
    return "up_right";
  };

  const updateFromPointer = useCallback(
    (clientX: number, clientY: number) => {
      const svg = svgRef.current;
      if (!svg) return;
      const rect = svg.getBoundingClientRect();
      const x = ((clientX - rect.left) / rect.width) * 200 - 100;
      const y = ((clientY - rect.top) / rect.height) * 200 - 100;
      const dist = Math.sqrt(x * x + y * y);
      const clamped = Math.min(dist, MAX_R);
      const angle = Math.atan2(y, x);
      setKnob({
        x: 100 + Math.cos(angle) * clamped,
        y: 100 + Math.sin(angle) * clamped,
      });

      if (clamped < MAX_R * DEAD_ZONE) {
        if (lastDirRef.current !== null) {
          lastDirRef.current = null;
          lastPanRef.current = 0;
          onMove(null, 0, 0);
        }
        return;
      }

      const direction = angleToDirection(angle);
      const magnitude = clamped / MAX_R;
      const panSpeed = Math.max(1, Math.round(magnitude * 24));
      const tiltSpeed = Math.max(1, Math.round(magnitude * 20));

      // También si empuja más o menos en la misma dirección: si no, la
      // cámara se queda a la velocidad con que empezó.
      if (direction !== lastDirRef.current || Math.abs(panSpeed - lastPanRef.current) >= 3) {
        lastDirRef.current = direction;
        lastPanRef.current = panSpeed;
        onMove(direction, panSpeed, tiltSpeed);
      }
    },
    [onMove],
  );

  const handlePointerDown = (e: React.PointerEvent<SVGSVGElement>) => {
    if (disabled) return;
    e.preventDefault();
    activeRef.current = true;
    (e.target as Element).setPointerCapture?.(e.pointerId);
    updateFromPointer(e.clientX, e.clientY);
  };

  const handlePointerMove = (e: React.PointerEvent<SVGSVGElement>) => {
    if (!activeRef.current) return;
    updateFromPointer(e.clientX, e.clientY);
  };

  const handlePointerUp = () => {
    if (!activeRef.current) return;
    activeRef.current = false;
    setKnob({ x: 100, y: 100 });
    lastDirRef.current = null;
    lastPanRef.current = 0;
    onRelease();
  };

  return (
    <svg
      ref={svgRef}
      viewBox="0 0 200 200"
      className={`joystick ${disabled ? "disabled" : ""}`}
      role="img"
      aria-label="Joystick: arrastra para mover la cámara (o usa las flechas del teclado)"
      onPointerDown={handlePointerDown}
      onPointerMove={handlePointerMove}
      onPointerUp={handlePointerUp}
      onPointerCancel={handlePointerUp}
    >
      <circle cx="100" cy="100" r="90" className="base" />
      <line x1="36" y1="36" x2="164" y2="164" className="guide" />
      <line x1="164" y1="36" x2="36" y2="164" className="guide" />
      <line x1="100" y1="10" x2="100" y2="190" className="guide" />
      <line x1="10" y1="100" x2="190" y2="100" className="guide" />
      <text x="100" y="22" textAnchor="middle" className="hint">▲</text>
      <text x="100" y="190" textAnchor="middle" className="hint">▼</text>
      <text x="14" y="105" className="hint">◀</text>
      <text x="180" y="105" className="hint">▶</text>
      <circle
        cx={knob.x}
        cy={knob.y}
        r="28"
        className={`knob ${activeRef.current ? "active" : ""}`}
      />
    </svg>
  );
}
