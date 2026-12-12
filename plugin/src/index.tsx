import {
  ButtonItem,
  DropdownItem,
  Field,
  PanelSection,
  PanelSectionRow,
  TextField,
  ToggleField,
  staticClasses,
} from "@decky/ui";
import { callable, definePlugin, toaster } from "@decky/api";
import { useEffect, useState } from "react";

interface Settings {
  enabled: boolean;
  port: number;
  listen: string;
  password: string;
  require_password: boolean;
  running: boolean;
  ips: string[];
}

const getSettings = callable<[], Settings>("get_settings");
const setEnabled = callable<[boolean], Settings>("set_enabled");
const setPort = callable<[number], Settings>("set_port");
const setListen = callable<[string], Settings>("set_listen");
const setPassword = callable<[string], Settings>("set_password");
const generatePassword = callable<[], Settings>("generate_password");
const setRequirePassword = callable<[boolean], Settings>("set_require_password");

function errorText(e: unknown): string {
  const m = e instanceof Error ? e.message : String(e);
  return m.split("\n").pop() || m;
}

function Content() {
  const [s, setS] = useState<Settings | null>(null);
  const [reveal, setReveal] = useState(false);
  const [portText, setPortText] = useState("");
  const [pwText, setPwText] = useState("");

  // Resolves whether the change was taken, so a field can keep or reset what was typed.
  const apply = async (p: Promise<Settings>): Promise<boolean> => {
    try {
      setS(await p);
      return true;
    } catch (e) {
      toaster.toast({ title: "dowser", body: errorText(e) });
      try {
        setS(await getSettings());
      } catch {
        /* backend unavailable */
      }
      return false;
    }
  };

  useEffect(() => {
    let alive = true;
    const load = () =>
      getSettings()
        .then((r) => alive && setS(r))
        .catch(() => {});
    load();
    // Picks up the daemon dying on its own.
    const t = setInterval(load, 3000);
    return () => {
      alive = false;
      clearInterval(t);
    };
  }, []);

  useEffect(() => {
    if (s) setPortText(String(s.port));
  }, [s?.port]);

  if (!s) {
    return (
      <PanelSection title="Remote UI">
        <PanelSectionRow>Loading...</PanelSectionRow>
      </PanelSection>
    );
  }

  const listenOptions = [
    { data: "all", label: "All interfaces" },
    { data: "localhost", label: "Localhost only" },
    ...s.ips.map((ip) => ({ data: ip, label: ip })),
  ];
  const urlIps = s.listen === "localhost" ? ["127.0.0.1"] : s.listen === "all" ? s.ips : [s.listen];

  return (
    <>
      <PanelSection title="Remote UI">
        <PanelSectionRow>
          <ToggleField
            label="Enable"
            description={s.enabled && !s.running ? "Enabled but not running, see dowserd.log" : undefined}
            checked={s.enabled}
            onChange={(v) => apply(setEnabled(v))}
          />
        </PanelSectionRow>
        <PanelSectionRow>
          <Field label="Status">{s.running ? "Running" : "Stopped"}</Field>
        </PanelSectionRow>
        {s.running &&
          urlIps.map((ip) => (
            <PanelSectionRow key={ip}>
              <Field label="Address">{`http://${ip}:${s.port}`}</Field>
            </PanelSectionRow>
          ))}
        <PanelSectionRow>
          <ToggleField
            label="Require password"
            description={
              s.require_password
                ? undefined
                : "Off: anyone on your network can read and change game memory, and change these settings"
            }
            checked={s.require_password}
            onChange={(v) => apply(setRequirePassword(v))}
          />
        </PanelSectionRow>
        {s.require_password && (
          <>
            <PanelSectionRow>
              <Field label="Password">{reveal ? s.password : "••••••••••••"}</Field>
            </PanelSectionRow>
            <PanelSectionRow>
              <ButtonItem layout="below" onClick={() => setReveal(!reveal)}>
                {reveal ? "Hide password" : "Show password"}
              </ButtonItem>
            </PanelSectionRow>
            <PanelSectionRow>
              <ButtonItem layout="below" onClick={() => apply(generatePassword())}>
                New password
              </ButtonItem>
            </PanelSectionRow>
          </>
        )}
        <PanelSectionRow>
          Plain HTTP: the password and memory traffic are not encrypted. Use on trusted networks only.
        </PanelSectionRow>
      </PanelSection>
      <PanelSection title="Settings">
        <PanelSectionRow>
          <TextField
            label="Port"
            mustBeNumeric
            value={portText}
            onChange={(e) => setPortText(e.target.value)}
            onBlur={() => {
              const n = Number(portText);
              if (n !== s.port)
                apply(setPort(n)).then((ok) => ok || setPortText(String(s.port)));
            }}
          />
        </PanelSectionRow>
        <PanelSectionRow>
          <DropdownItem
            label="Listen on"
            rgOptions={listenOptions}
            selectedOption={s.listen}
            onChange={(o) => apply(setListen(o.data))}
          />
        </PanelSectionRow>
        {s.require_password && (
        <PanelSectionRow>
          <TextField
            label="Custom password (12+ characters)"
            bIsPassword
            value={pwText}
            onChange={(e) => setPwText(e.target.value)}
            onBlur={() => {
              if (pwText) apply(setPassword(pwText)).then((ok) => ok && setPwText(""));
            }}
          />
        </PanelSectionRow>
        )}
        <PanelSectionRow>
          {`Everything else (threads, features, AI agents, repositories, hidden processes) is in dowser's Settings in the web UI${urlIps.length ? `: http://${urlIps[0]}:${s.port}` : ""}.`}
        </PanelSectionRow>
      </PanelSection>
    </>
  );
}

export default definePlugin(() => ({
  name: "dowser",
  titleView: <div className={staticClasses.Title}>dowser</div>,
  content: <Content />,
  icon: (
    <svg viewBox="0 0 256 256" width="1em" height="1em" fill="none" stroke="currentColor" strokeLinecap="round">
      <path d="M58 40Q96 70 128 104Q160 70 198 40M128 104V150" strokeWidth={22} strokeLinejoin="round" />
      <path d="M96 171.4A34 34 0 0 1 116.4 151M139.6 151A34 34 0 0 1 160 171.4" strokeWidth={14} />
      <rect x="110" y="178" width="36" height="26" rx="5" fill="currentColor" stroke="none" />
    </svg>
  ),
}));
