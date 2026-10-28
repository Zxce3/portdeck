export interface Interface { sys: string; class: number; driver: string | null }
export interface Device {
  sys: string; vendor_id: string; product_id: string; manufacturer: string; product: string;
  serial: string; class: string; speed_mbps: string; max_power_ma: number; authorized: boolean;
  autosuspend: string; runtime_status: string; interfaces: Interface[];
  block_devices: { name: string; mounts: string[] }[]; net_interfaces: string[]; ports: Port[];
}
export interface Port {
  id: string; connect_type: 'hotplug' | 'hardwired' | 'not_used' | 'unknown';
  disabled: boolean; power_switching: boolean; device: Device | null;
}
export interface ActionState { action: string; available: boolean; reason: string | null; warning: string | null }
export interface PortStatus { name: string | null; lock: string | null; actions: ActionState[] }
export interface Rule {
  id: number; allow: boolean; label: string;
  matcher: { type: 'device'; vendor_id: string; product_id: string; serial: string } | { type: 'port'; port: string };
}
export interface Snapshot {
  hardware: { ports: Port[]; inputs: { name: string; builtin: boolean }[] };
  status: Record<string, PortStatus>;
  rules: Rule[]; block_unknown: boolean; paused: boolean;
  pending: { id: number; description: string; seconds_left: number }[];
}
export interface HistoryEvent { time: number; kind: string; port: string; message: string }
