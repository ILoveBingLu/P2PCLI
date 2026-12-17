import { useState, type FormEvent } from "react";
import { Alert, AlertDescription, Button, Field, FieldDescription, FieldLabel, Input } from "@p2pcli/plugin-ui";
import { MIN_PASSPHRASE } from "./SetupForm";

interface Props {
  /** unlock：输口令解锁；create：远端还没有数据，再输一遍口令确认新建 */
  mode: "unlock" | "create";
  where: string;
  busy: string | null;
  error: string | null;
  /** create 模式下第一次输的口令，用来核对 */
  expected?: string;
  onSubmit(passphrase: string): void;
  onSettings(): void;
  onCancel?: () => void;
}

export function PassphraseForm({ mode, where, busy, error, expected, onSubmit, onSettings, onCancel }: Props) {
  const [value, setValue] = useState("");
  const [problem, setProblem] = useState<string | null>(null);

  function submit(e: FormEvent) {
    e.preventDefault();
    if (mode === "unlock" && [...value].length < MIN_PASSPHRASE) return setProblem(`同步口令至少 ${MIN_PASSPHRASE} 个字符`);
    if (mode === "create" && value !== expected) return setProblem("两次输的口令不一样");
    setProblem(null);
    onSubmit(value);
    setValue("");
  }

  return (
    <form onSubmit={submit} className="flex flex-col gap-4">
      <p className="text-sm text-muted-foreground break-all">{where}</p>
      {mode === "create" && (
        <Alert>
          <AlertDescription>
            这个位置还没有同步数据。再输一遍口令，就用它新建；以后每台电脑都要用这个口令。
          </AlertDescription>
        </Alert>
      )}
      <Field>
        <FieldLabel htmlFor="es-unlock">{mode === "create" ? "再输一遍同步口令" : "同步口令"}</FieldLabel>
        <Input
          id="es-unlock"
          type="password"
          value={value}
          onChange={(e) => setValue(e.target.value)}
          autoComplete={mode === "create" ? "new-password" : "current-password"}
          autoFocus
        />
        <FieldDescription>口令不会保存；解锁后内存里只留由它生成的密钥，点“锁定”或关掉插件界面就清掉。</FieldDescription>
      </Field>
      {(problem || error) && (
        <Alert variant="destructive">
          <AlertDescription>{problem ?? error}</AlertDescription>
        </Alert>
      )}
      <div className="flex flex-wrap justify-end gap-2">
        {onCancel ? (
          <Button variant="ghost" onPress={onCancel} disabled={!!busy}>
            取消
          </Button>
        ) : (
          <Button variant="ghost" onPress={onSettings} disabled={!!busy}>
            修改存储位置
          </Button>
        )}
        <Button type="submit" disabled={!!busy}>
          {busy ?? (mode === "create" ? "新建并解锁" : "解锁")}
        </Button>
      </div>
    </form>
  );
}
