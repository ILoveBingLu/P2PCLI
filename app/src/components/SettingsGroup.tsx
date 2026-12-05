import type { ReactNode } from "react";

/** 设置页里一页分成几段时的一段：小标题、可选的一句说明，下面是这一段的设置项 */
export function SettingsGroup({
  title,
  description,
  children,
}: {
  title: string;
  description?: ReactNode;
  children: ReactNode;
}) {
  return (
    <section className="settings-group">
      <header className="settings-group-header">
        <h3 className="settings-group-title">{title}</h3>
        {description && <p className="detail-note">{description}</p>}
      </header>
      <div className="settings-group-body">{children}</div>
    </section>
  );
}
