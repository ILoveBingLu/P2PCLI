import type { Device } from "@p2pcli/plugin-sdk";
import { Badge } from "@p2pcli/plugin-ui";

const STATUS = {
  online: { label: "在线", variant: "success" },
  offline: { label: "离线", variant: "secondary" },
  unknown: { label: "未知", variant: "outline" },
} as const;

export function StatusBadge({ status }: { status: Device["status"] }) {
  const { label, variant } = STATUS[status];
  return <Badge variant={variant}>{label}</Badge>;
}
