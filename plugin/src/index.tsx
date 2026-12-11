import {
  ButtonItem,
  DialogButton,
  DropdownItem,
  Field,
  PanelSection,
  PanelSectionRow,
  SliderField,
  TextField,
  ToggleField,
  staticClasses,
} from "@decky/ui";
import { callable, definePlugin, toaster } from "@decky/api";
import { useEffect, useRef, useState } from "react";

interface Settings {
  enabled: boolean;
  port: number;
  listen: string;
  password: string;
  require_password: boolean;
  all_users: boolean;
  workers: number | null;
  debugger: boolean;
  mcp: boolean;
  mcp_inject: boolean;
  repos: string[];
  repo_token_set: boolean;
  hidden: string[];
  hidden_custom: boolean;
  running: boolean;
  ips: string[];
  cpus: number;
}

const getSettings = callable<[], Settings>("get_settings");
const setEnabled = callable<[boolean], Settings>("set_enabled");
const setPort = callable<[number], Settings>("set_port");
const setListen = callable<[string], Settings>("set_listen");
const setPassword = callable<[string], Settings>("set_password");
const generatePassword = callable<[], Settings>("generate_password");
const setAllUsers = callable<[boolean], Settings>("set_all_users");
const setRequirePassword = callable<[boolean], Settings>("set_require_password");
const setWorkers = callable<[number | null], Settings>("set_workers");
const setDebugger = callable<[boolean], Settings>("set_debugger");
const setMcp = callable<[boolean], Settings>("set_mcp");
const setMcpInject = callable<[boolean], Settings>("set_mcp_inject");
const setRepos = callable<[string[]], Settings>("set_repos");
const setRepoToken = callable<[string], Settings>("set_repo_token");
const setHidden = callable<[string[] | null], Settings>("set_hidden");

function errorText(e: unknown): string {
  const m = e instanceof Error ? e.message : String(e);
  return m.split("\n").pop() || m;
}

function Content() {
  const [s, setS] = useState<Settings | null>(null);
  const [reveal, setReveal] = useState(false);
  const [portText, setPortText] = useState("");
  const [pwText, setPwText] = useState("");
  const [repoText, setRepoText] = useState("");
  const [tokenText, setTokenText] = useState("");
  const [hideText, setHideText] = useState("");
  const [showHidden, setShowHidden] = useState(false);
  const [workersDraft, setWorkersDraft] = useState<number | null>(null);
  const workersTimer = useRef<ReturnType<typeof setTimeout>>(undefined);

  const apply = async (p: Promise<Settings>) => {
    try {
      setS(await p);
    } catch (e) {
      toaster.toast({ title: "dowser", body: errorText(e) });
      try {
        setS(await getSettings());
      } catch {
        /* backend unavailable */
      }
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

  // The value waiting for the timer, applied at once if the panel closes first.
  const workersPending = useRef<{ workers: number | null } | null>(null);
  const flushWorkers = () => {
    clearTimeout(workersTimer.current);
    const p = workersPending.current;
    workersPending.current = null;
    return p ? apply(setWorkers(p.workers)) : Promise.resolve();
  };
  useEffect(() => () => void flushWorkers(), []);

  // Each change restarts dowserd, so wait until the slider stops moving.
  const changeWorkers = (cpus: number, v: number) => {
    setWorkersDraft(v);
    clearTimeout(workersTimer.current);
    workersPending.current = { workers: v >= cpus ? null : v };
    workersTimer.current = setTimeout(() => {
      flushWorkers().then(() => setWorkersDraft((d) => (d === v ? null : d)));
    }, 500);
  };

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
                : "Off: anyone on your network can read and change game memory"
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
              if (n !== s.port) apply(setPort(n));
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
              if (pwText) apply(setPassword(pwText)).then(() => setPwText(""));
            }}
          />
        </PanelSectionRow>
        )}
        <PanelSectionRow>
          <ToggleField
            label="All users' processes"
            description="Off lists only the deck user's processes"
            checked={s.all_users}
            onChange={(v) => apply(setAllUsers(v))}
          />
        </PanelSectionRow>
        <PanelSectionRow>
          <ToggleField
            label="Find what writes and code injection"
            description="Off disables the ptrace-based features"
            checked={s.debugger}
            onChange={(v) => apply(setDebugger(v))}
          />
        </PanelSectionRow>
        <PanelSectionRow>
          <ToggleField
            label="AI agent access (MCP)"
            description={
              s.mcp
                ? `Agents connect to /mcp on the address below${s.require_password ? ", with the password as a Bearer token" : ""}; they can read and change game memory`
                : "Off: no MCP endpoint"
            }
            checked={s.mcp}
            onChange={(v) => apply(setMcp(v))}
          />
        </PanelSectionRow>
        {s.mcp && s.debugger && (
        <PanelSectionRow>
          <ToggleField
            label="Let agents inject code"
            description="Catchers, scripts, speedhack and unrandomizer for agents; a wrong guess can crash the game"
            checked={s.mcp_inject}
            onChange={(v) => apply(setMcpInject(v))}
          />
        </PanelSectionRow>
        )}
        <PanelSectionRow>
          <TextField
            label="Add a knowledge repository"
            description="GitHub owner/name with game notes and saved lists (download, and upload as pull requests). The first one is the default. Needs internet."
            value={repoText}
            onChange={(e) => setRepoText(e.target.value)}
          />
        </PanelSectionRow>
        <PanelSectionRow>
          <ButtonItem
            layout="below"
            disabled={!repoText.trim()}
            onClick={() => apply(setRepos([...s.repos, repoText.trim()])).then(() => setRepoText(""))}
          >
            Add repository
          </ButtonItem>
        </PanelSectionRow>
        {s.repos.map((r, i) => (
          <PanelSectionRow key={r}>
            <ButtonItem
              layout="inline"
              label={i === 0 ? `${r} (default)` : r}
              onClick={() => apply(setRepos(s.repos.filter((x) => x !== r)))}
            >
              Remove
            </ButtonItem>
          </PanelSectionRow>
        ))}
        {s.repos.length > 0 && (
        <PanelSectionRow>
          <TextField
            label={s.repo_token_set ? "Upload token (set; type to replace)" : "Upload token (optional)"}
            description="A GitHub token that may open pull requests; kept on the Deck only. Without one, download only."
            bIsPassword
            value={tokenText}
            onChange={(e) => setTokenText(e.target.value)}
            onBlur={() => {
              if (tokenText) apply(setRepoToken(tokenText)).then(() => setTokenText(""));
            }}
          />
        </PanelSectionRow>
        )}
        {s.repos.length > 0 && s.repo_token_set && (
        <PanelSectionRow>
          <ButtonItem layout="below" onClick={() => apply(setRepoToken(""))}>
            Remove the upload token
          </ButtonItem>
        </PanelSectionRow>
        )}
        <PanelSectionRow>
          <SliderField
            label="Scan threads"
            description={s.workers === null && workersDraft === null ? `Auto (${s.cpus})` : undefined}
            value={workersDraft ?? s.workers ?? s.cpus}
            min={1}
            max={s.cpus}
            step={1}
            showValue
            notchTicksVisible
            onChange={(v) => changeWorkers(s.cpus, v)}
          />
        </PanelSectionRow>
      </PanelSection>
      <PanelSection title="Hidden processes">
        <PanelSectionRow>
          Never listed in the remote UI. Names are matched without .exe, ignoring case; * matches
          anything. A change restarts dowserd.
        </PanelSectionRow>
        <PanelSectionRow>
          <TextField
            label="Hide a process name"
            value={hideText}
            onChange={(e) => setHideText(e.target.value)}
          />
        </PanelSectionRow>
        <PanelSectionRow>
          <ButtonItem
            layout="below"
            disabled={!hideText.trim()}
            onClick={() => apply(setHidden([...s.hidden, hideText])).then(() => setHideText(""))}
          >
            Hide it
          </ButtonItem>
        </PanelSectionRow>
        <PanelSectionRow>
          <ButtonItem layout="below" onClick={() => setShowHidden(!showHidden)}>
            {showHidden ? "Hide the list" : `Show the list (${s.hidden.length})`}
          </ButtonItem>
        </PanelSectionRow>
        {showHidden &&
          s.hidden.map((p) => (
            <PanelSectionRow key={p}>
              <Field label={p}>
                <DialogButton
                  style={{ minWidth: "auto", padding: "0 0.75em" }}
                  onClick={() => apply(setHidden(s.hidden.filter((x) => x !== p)))}
                >
                  Show
                </DialogButton>
              </Field>
            </PanelSectionRow>
          ))}
        {s.hidden_custom && (
          <PanelSectionRow>
            <ButtonItem layout="below" onClick={() => apply(setHidden(null))}>
              Reset to the default list
            </ButtonItem>
          </PanelSectionRow>
        )}
      </PanelSection>
    </>
  );
}

export default definePlugin(() => ({
  name: "dowser",
  titleView: <div className={staticClasses.Title}>dowser</div>,
  content: <Content />,
  icon: <span>◎</span>,
}));
