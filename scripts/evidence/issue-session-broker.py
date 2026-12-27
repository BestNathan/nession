#!/usr/bin/env python3
"""Operator-side, loopback-only one-run capability for a disposable Issue Session.

Run on the trusted staging management host. The GitHub runner receives only a
short-lived ticket, never kubectl credentials or the isolated Server token.
"""
import argparse
import base64
import hashlib
import hmac
import http.server
import json
import pathlib
import re
import secrets
import socket
import subprocess
import sys
import time
import urllib.request
import uuid

REPO = "BestNathan/nession"
ENVIRONMENT = "staging-01"
NAMESPACE = "nession"
SECRET_ENVIRONMENT = "nession-issue-session-case"
SECRET_NAME = "ISSUE_SESSION_CASE_TICKET"
if not __debug__:
    raise RuntimeError("Issue Session broker requires validation enabled")

ARCHIVE_SHA256 = "5723c51c71532ed4b14f842a1378b1662ec893164613f639aa61a6bdb13248e9"


def command(args, data=None, timeout=35):
    result = subprocess.run(args, input=data, capture_output=True, timeout=timeout)
    if result.returncode:
        raise RuntimeError("management command failed")
    return result.stdout


def gh(path):
    return json.loads(command(["gh", "api", "repos/" + REPO + "/" + path]))


def kube(*args):
    return json.loads(command(["kubectl", "get", "-n", NAMESPACE, *args, "-o", "json"]))


def poll(probe, timeout=30):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            value = probe()
            if value:
                return value
        except (OSError, RuntimeError):
            pass
        time.sleep(.3)
    raise TimeoutError("setup timeout")


def port_ready(port):
    with socket.create_connection(("127.0.0.1", port), timeout=.3):
        return True


class RejectRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        raise RuntimeError("upstream redirect rejected")


def rpc_response(raw, request_id):
    if raw.lstrip().startswith("{"):
        value = json.loads(raw)
        if value.get("id") == request_id:
            return value
    else:
        # SSE includes keepalive and control frames with empty or non-JSON data.
        # Only an actual JSON-RPC response for this request may settle the call.
        for line in raw.splitlines():
            if line.startswith("data:") and line[5:].lstrip().startswith("{"):
                value = json.loads(line[5:])
                if value.get("id") == request_id:
                    return value
    raise RuntimeError("matching MCP response missing")


class MCP:
    def __init__(self, port, token):
        self.url = f"http://127.0.0.1:{port}/mcp"
        self.token = token
        self.session = None
        self.request_id = 0
        self.rpc("initialize", {"protocolVersion":"2025-03-26", "capabilities":{},
                                "clientInfo":{"name":"trusted-issue-session", "version":"1"}})
        assert self.session
        self.rpc("notifications/initialized", notification=True)

    def rpc(self, method, params=None, notification=False):
        self.request_id += 1
        message = {"jsonrpc":"2.0", "method":method}
        if not notification:
            message["id"] = self.request_id
        if params is not None:
            message["params"] = params
        headers = {"Authorization":"Bearer " + self.token, "Content-Type":"application/json",
                   "Accept":"application/json, text/event-stream"}
        if self.session:
            headers.update({"Mcp-Session-Id":self.session, "MCP-Protocol-Version":"2025-03-26"})
        with urllib.request.build_opener(urllib.request.ProxyHandler({}), RejectRedirect()).open(urllib.request.Request(self.url, json.dumps(message).encode(), headers), timeout=30) as response:
            self.session = response.headers.get("Mcp-Session-Id", self.session)
            raw = response.read(4 * 1024 * 1024).decode()
        if notification:
            return None
        value = rpc_response(raw, self.request_id)
        if "error" in value:
            raise RuntimeError("RPC failed")
        return value["result"]

    def call(self, name, args):
        result = self.rpc("tools/call", {"name":name, "arguments":args})
        if result.get("isError"):
            raise RuntimeError("MCP tool failed")
        return result.get("structuredContent") or json.loads(result["content"][0]["text"])


PROJECT_SCRIPT = r"""
const fs = require('node:fs');
const {port, token, agent, workspace, name, project} = JSON.parse(fs.readFileSync(0,'utf8'));
const ws = new WebSocket('ws://127.0.0.1:' + port + '/ws');
function request(wire,payload) {
  return new Promise((resolve,reject) => {
    const id=crypto.randomUUID();
    const timeout=setTimeout(() => reject(new Error('timeout')),15000);
    const listener=e => {
      let row; try {row=JSON.parse(e.data);} catch {return;}
      if(row.id!==id || row.msg_type!==wire) return;
      clearTimeout(timeout);ws.removeEventListener('message',listener);resolve(row.payload);
    };
    ws.addEventListener('message',listener);
    ws.send(JSON.stringify({msg_type:wire,id,timestamp:Date.now(),payload}));
  });
}
ws.addEventListener('open',async () => {
  try {
    const auth=await request('server.auth',{auth_token:token,client_id:null});
    if(auth.status!=='success') throw Error('auth');
    const result= project ? await request('server.project.delete',{project_id:project}) :
      await request('server.project.create',{name,locations:[{agent_id:agent,path:workspace}]});
    if(!result.success) throw Error('project');
    process.stdout.write(JSON.stringify(project ? {deleted:true} : {project_id:result.project.project_id}));
    ws.close();
  } catch {ws.close();process.exitCode=1;}
},{once:true});
setTimeout(()=>process.exit(1),45000).unref();
"""


# Session termination does not guarantee that a manually launched Codex has
# exited. Only signal processes that independently match this lease's UID,
# executable, working directory and command identity. Never signal foreign
# processes merely because they have an open file in the workspace.
CLEANUP_SCRIPT = r"""
import os,pathlib,re,signal,sys,time,shutil
root=pathlib.Path(sys.argv[1])
assert root.parent==pathlib.Path('/tmp') and re.fullmatch(r'issue-session-[a-f0-9]{16}',root.name)
if not root.exists(): sys.exit(0)
assert root.stat().st_uid==os.getuid() and not root.is_symlink()
owned=str(root)+'/'
fixture=str(root/'model.py').encode()
def scan():
 selected={}; foreign=[]
 for proc in pathlib.Path('/proc').iterdir():
  if not proc.name.isdigit() or int(proc.name)==os.getpid():continue
  try:
   args=(proc/'cmdline').read_bytes(); cwd=os.readlink(proc/'cwd'); exe=os.readlink(proc/'exe')
   if not (owned.encode() in args or cwd.startswith(owned) or exe.startswith(owned)):continue
   same_uid=proc.stat().st_uid==os.getuid()
   codex=(exe.startswith(str(root/'pkg')+'/') or exe.startswith(str(root/'home'/'packages')+'/')) and cwd.startswith(owned) and owned.encode() in args
   codex_child=False
   try:
    codex_child=cwd.startswith(owned) and (b'CODEX_HOME='+str(root/'home').encode()+b'\x00') in (proc/'environ').read_bytes()
   except OSError:pass
   model=fixture in args and pathlib.Path(exe).name.startswith('python')
   if same_uid and (codex or codex_child or model):
    selected[int(proc.name)]=(proc/'stat').read_text().rpartition(')')[2].split()[19]
   else:foreign.append(int(proc.name))
  except OSError:pass
 return selected,foreign
selected,foreign=scan()
assert not foreign,'foreign process references test scratch'
def signal_owned(targets,sig):
 for pid,start in targets.items():
  proc=pathlib.Path('/proc')/str(pid)
  try:
   if (proc/'stat').read_text().rpartition(')')[2].split()[19]==start:os.kill(pid,sig)
  except OSError:pass
signal_owned(selected,signal.SIGTERM)
for _ in range(12):
 remaining,foreign=scan()
 if not remaining and not foreign:break
 time.sleep(.25)
if remaining and not foreign:
 signal_owned(remaining,signal.SIGKILL)
 for _ in range(20):
  remaining,foreign=scan()
  if not remaining and not foreign:break
  time.sleep(.25)
assert not remaining and not foreign,'test process cleanup incomplete'
shutil.rmtree(root)
assert not root.exists()
"""


def verify_overlay_unchanged(expected_entries, current_entries):
    def digest(entries):
        assert isinstance(entries, list) and entries
        return sorted((x["name"], x["type"], x["sha"]) for x in entries)
    assert digest(current_entries) == digest(expected_entries)


class Lease:
    def __init__(self, receipt, issue, criterion, target):
        self.git_order = (issue, criterion) == (974, "SC-04")
        self.environment = "staging-02" if self.git_order else ENVIRONMENT
        self.receipt = receipt
        self.issue = issue
        self.criterion = criterion
        self.target = target
        self.allocation = receipt["issue_deployment"]["allocation_id"]
        self.revision = receipt["gitops_revision"]
        self.workloads = receipt["issue_deployment"]["workloads"]
        assert receipt["environment_id"] == self.environment and receipt["namespace"] == NAMESPACE
        assert receipt["source_sha"] == target and receipt["issue_deployment"]["issue_number"] == issue
        self.nonce = secrets.token_hex(8)
        self.attempt_id = str(uuid.uuid4())
        self.name = "issue-session-" + self.nonce
        self.root = "/tmp/" + self.name
        self.workspace = self.root + "/work"
        self.home = self.root + "/home"
        self.prompt = "Reply with exactly BLUE-" + self.nonce
        self.reply = "ACK-" + self.nonce
        self.ticket = secrets.token_hex(32)
        self.started = False
        self.finished = False
        self.instance = None
        self.project = None
        self.reference = None
        self.operation = 0
        self.forward = None
        self.fixture = None
        self.client = None
        self.profile = False
        self.pods = None
        self.scratch_cleaned = False
        self.deadline = time.monotonic() + 900

    def verify_slot(self, pool):
        slot = next(x for x in pool["slots"] if x["environment_id"] == self.environment)
        assert slot["state"] == "allocated" and slot["owner_issue"] == self.issue
        assert slot["allocation_id"] == self.allocation and slot["desired"]["source_sha"] == self.target
        assert slot["desired_request_id"] == self.receipt["issue_deployment"]["request_id"]

    def live(self):
        head = gh("git/ref/heads/gitops")["object"]["sha"]
        if head != self.revision:
            verify_overlay_unchanged(
                gh(f"contents/environments/{self.environment}?ref={self.revision}"),
                gh(f"contents/environments/{self.environment}?ref={head}"),
            )
        content = gh("contents/environments/issue-pool.json?ref=" + head)
        pool = json.loads(base64.b64decode(content["content"]))
        self.verify_slot(pool)
        pods = {}
        for workload in self.receipt["workloads"]:
            role = workload["role"]
            name = "nession-" + role + "-" + self.environment + "-isolated"
            assert workload["name"] == name
            dep = kube("deployment", name)
            assert dep["metadata"]["uid"] == workload["uid"]
            assert dep["metadata"]["generation"] == workload["generation"] == dep["status"]["observedGeneration"]
            assert dep["spec"]["replicas"] == dep["status"]["readyReplicas"] == 1
            selector = dep["spec"]["selector"]["matchLabels"]
            matches = kube("pods", "-l", ",".join(f"{k}={v}" for k,v in selector.items()))["items"]
            running = [p for p in matches if not p["metadata"].get("deletionTimestamp") and p["status"].get("phase") == "Running"]
            assert len(running) == 1
            pod = running[0]
            statuses = pod["status"]["containerStatuses"]
            assert all(c["ready"] for c in statuses)
            assert any(c["imageID"].removeprefix("docker-pullable://") == workload["image_id"] for c in statuses)
            pods[role] = (pod["metadata"]["name"], pod["metadata"]["uid"])
        assert set(pods) == {"agent","server","ui"}
        if self.pods is not None:
            assert self.pods == pods
        return pods

    def execute(self, args, data=None, timeout=60):
        return command(["kubectl","exec","-i","-n",NAMESPACE,self.pods["agent"][0],"--",*args],data,timeout)

    def preparation(self, archive):
        self.pods = self.live()
        if self.git_order:
            # A fresh, exclusive root. No model package or terminal fixture.
            self.execute(["mkdir", "-m", "700", self.root])
            self.exclusive_root = True
            self.execute(["mkdir", self.workspace, self.home])
            self.execute(["python3","-c",
                "import pathlib,sys;pathlib.Path(sys.argv[1]).open('x').write(sys.argv[2])",
                self.root+"/owner", self.attempt_id])
        else:
            self.prepare_terminal(archive)
        self.connect_slot()

    def prepare_terminal(self, archive):
        with archive.open("rb") as package:
            assert hashlib.file_digest(package, "sha256").hexdigest() == ARCHIVE_SHA256
        self.execute(["sh","-c",f"umask 077; mkdir -p {self.workspace} {self.home} {self.root}/pkg"])
        with archive.open("rb") as source:
            upload = subprocess.run(["kubectl","exec","-i","-n",NAMESPACE,self.pods["agent"][0],"--","sh","-c",
                f"umask 077; cat > {self.root}/codex.tar.gz"],stdin=source,capture_output=True,timeout=450)
            assert upload.returncode == 0
        assert self.execute(["sha256sum",self.root+"/codex.tar.gz"]).decode().split()[0] == ARCHIVE_SHA256
        self.execute(["python3","-c","import tarfile,sys,pathlib,shutil,os\nroot=pathlib.Path(sys.argv[2]); archive=tarfile.open(sys.argv[1])\nfor member in archive:\n path=pathlib.PurePosixPath(member.name)\n assert not path.is_absolute() and '..' not in path.parts and (member.isfile() or member.isdir())\n dest=root.joinpath(*path.parts)\n if member.isdir():\n  dest.mkdir(mode=0o700,parents=True,exist_ok=True)\n else:\n  dest.parent.mkdir(mode=0o700,parents=True,exist_ok=True)\n  with archive.extractfile(member) as source, dest.open('xb') as target: shutil.copyfileobj(source,target)\n  dest.chmod(0o700 if member.mode & 0o111 else 0o600)\n",self.root+"/codex.tar.gz",self.root+"/pkg"],timeout=120)
        assert self.execute([self.root+"/pkg/bin/codex","--version"]).decode().strip() == "codex-cli 0.177.4"
        # Evict only the verified fixture files from this agent cgroup cache.
        self.execute(["python3","-c","import sys\nimport pathlib,os\nroot=pathlib.Path(sys.argv[1]);(root/'codex.tar.gz').unlink()\nfor path in root.rglob('*'):\n if path.is_file():\n  with path.open('rb') as file:\n   os.fsync(file.fileno());os.posix_fadvise(file.fileno(),0,0,os.POSIX_FADV_DONTNEED)\n",self.root],timeout=120)
        fixture = pathlib.Path(__file__).with_name("issue-session-model.py").read_bytes()
        self.execute(["sh","-c",f"cat > {self.root}/model.py"],fixture)
        self.fixture = subprocess.Popen(["kubectl","exec","-n",NAMESPACE,self.pods["agent"][0],"--","python3",self.root+"/model.py",self.prompt,self.reply,self.root],stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
        port = int(poll(lambda: self.execute(["cat",self.root+"/model-ready"]).decode().strip()))
        config = f'''model = "gpt-5"
check_for_update_on_startup = false
model_provider = "fixture"
[model_providers.fixture]
name = "Nession staging test"
base_url = "http://127.0.0.1:{port}/v1"
wire_api = "responses"
[projects."{self.workspace}"]
trust_level = "trusted"
'''
        self.execute(["sh","-c",f"cat > {self.home}/config.toml"],config.encode())

    def connect_slot(self):
        dep = kube("deployment","nession-server-" + self.environment + "-isolated")
        ref = next(e["valueFrom"]["secretKeyRef"] for c in dep["spec"]["template"]["spec"]["containers"] for e in c.get("env",[]) if e["name"] == "SERVER_AUTH_TOKEN")
        assert ref["name"] == "n-auth-" + self.allocation.replace("-", "") + "-" + self.environment + "-isolated" and ref["key"] == "auth-token"
        secret = kube("secret",ref["name"])
        self.token = base64.b64decode(secret["data"][ref["key"]]).decode().strip()
        assert self.token
        with socket.socket() as listener:
            listener.bind(("127.0.0.1",0))
            self.port = listener.getsockname()[1]
        self.forward = subprocess.Popen(["kubectl","port-forward","-n",NAMESPACE,"pod/"+self.pods["server"][0],f"{self.port}:18080","--address","127.0.0.1"],stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
        poll(lambda:port_ready(self.port))
        self.client = MCP(self.port,self.token)
        agents = self.client.call("nession_server_list_agents",{})["agents"]
        assert len(agents) == 1 and agents[0]["agent_id"] == "k8s-agent-" + self.environment + "-isolated"
        self.agent = agents[0]["agent_id"]
        result = self.client.call("nession_server_env_write",{"name":self.name+".env","source":"server","content":f"HOME={self.home}\nCODEX_HOME={self.home}\n"})
        assert result["success"]
        self.profile = True
        self.project = self.project_request()["project_id"]

    def project_request(self, project=None):
        return json.loads(command(["node","-e",PROJECT_SCRIPT],json.dumps({"port":self.port,"token":self.token,"agent":self.agent,"workspace":self.workspace,"name":self.name,"project":project}).encode(),timeout=50))

    def fence(self, body):
        expected = {"issue":self.issue,"criterion":self.criterion,"target_sha":self.target,"allocation_id":self.allocation,
                    "gitops_revision":self.revision,"workloads":self.workloads}
        assert all(body.get(key) == value for key,value in expected.items())
        assert type(body.get("run_id")) is int and type(body.get("run_attempt")) is int
        self.live()

    def begin(self, body):
        assert not self.started and not self.finished
        self.fence(body)
        run = gh(f"actions/runs/{body['run_id']}/attempts/{body['run_attempt']}")
        assert run["head_branch"] == "main" and run["event"] == "workflow_dispatch"
        assert run["path"] == ".github/workflows/acceptance-cases.yml" and run["actor"]["id"] == run["triggering_actor"]["id"] == 26139217
        assert run["status"] == "in_progress"
        self.started = True
        self.run = (body["run_id"], body["run_attempt"])
        return {"nonce":self.nonce,"attempt_id":self.attempt_id,"project_id":self.project,"agent_id":self.agent,"workloads":self.workloads}

    def call(self, body):
        assert self.started and not self.finished
        tool, args = body["name"], body["args"]
        assert args.get("agent_id") == self.agent
        bound = {"agent_id":self.agent,"name":self.name,"expected_instance_id":self.instance}
        if tool in ("nession_session_create", "nession_agent_session_input", "nession_agent_kill_session"):
            self.live()
        if tool == "nession_session_create":
            if self.git_order:
                assert not self.operation
            assert self.instance is None and args == {"scope":{"kind":"project","project_id":self.project},
              "attempt_id":self.attempt_id,"agent_id":self.agent,"name":self.name,
              "target":{"kind":"existing","working_dir":self.workspace},"environment":{"mode":"replace","env_files":[{"name":self.name+".env","source":"server"}]}}
            result = self.client.call(tool,args)
            self.instance = result["instance_id"]
            return result
        assert self.instance is not None
        if tool == "nession_server_project_session_list":
            assert args == {"project_id":self.project,"agent_id":self.agent,"force":True}
        elif self.git_order and tool != "nession_agent_kill_session":
            raise ValueError("Git Case cannot send terminal input or read conversations")
        elif tool == "nession_agent_list_sessions":
            assert args == {"agent_id":self.agent}
        elif tool == "nession_agent_session_capture":
            assert args == {**bound,"mode":"text","history_lines":0}
        elif tool == "nession_agent_session_input":
            launch = f"HOME={self.home} CODEX_HOME={self.home} ../pkg/bin/codex --no-alt-screen"
            batches = [[{"type":"text","text":launch}],[{"type":"key","key":"enter"}],
                       [{"type":"text","text":self.prompt}],[{"type":"key","key":"enter"}]]
            assert self.operation < len(batches) and args == {**bound,"actions":batches[self.operation]}
            self.operation += 1
        elif tool == "nession_coding_agent_list_conversations":
            assert args == {"agent_id":self.agent,"provider_id":"codex","session":self.name,"cwd":self.workspace}
            result = self.client.call(tool,args)
            if len(result["result"]["items"]) == 1:
                self.reference = result["result"]["items"][0]["conversation_ref"]
            return result
        elif tool == "nession_coding_agent_get_conversation":
            assert self.reference and args == {"agent_id":self.agent,"conversation_ref":self.reference}
        elif tool == "nession_agent_kill_session":
            assert args == bound
        else:
            raise ValueError("tool not in Session Case scope")
        result = self.client.call(tool,args)
        if tool == "nession_agent_session_capture":
            result["fixture_requests"] = int(self.execute(["cat",self.root+"/model-counter"]).decode())
        if tool in ("nession_agent_list_sessions","nession_server_project_session_list"):
            result["sessions"] = [s for s in result["sessions"] if s.get("instance_id") == self.instance and s["name"] == self.name]
        return result

    def check_git_order(self, body):
        assert self.git_order and self.started and not self.finished and self.operation == 0
        assert self.instance and body["instance_id"] == self.instance
        assert self.client is not None
        self.fence(body)
        assert self.run == (body["run_id"],body["run_attempt"])
        # The request only selects this fixed operation. No socket, resource,
        # script, path or repository is supplied by the caller.
        assert set(body) == {"issue","criterion","target_sha","allocation_id",
            "gitops_revision","run_id","run_attempt","workloads","instance_id"}
        from git_order_probe import observe
        proof = observe(self)
        self.live()
        self.operation = 1
        return proof

    def finish(self, body):
        assert self.started and not self.finished and self.run == (body["run_id"],body["run_attempt"])
        self.fence(body)
        assert self.operation == (1 if self.git_order else 4) and self.instance
        sessions = self.client.call("nession_agent_list_sessions",{"agent_id":self.agent})["sessions"]
        assert not any(s.get("instance_id") == self.instance or s["name"] == self.name for s in sessions)
        self.cleanup()
        self.cleanup_scratch()
        self.live()
        self.finished = True
        return {"workloads":self.workloads,"cleanup_readback":True}

    def cleanup(self):
        if self.client:
            self.live()
        if self.client and self.project and self.instance is None:
            scoped = self.client.call("nession_server_project_session_list",{"project_id":self.project,"agent_id":self.agent,"force":True})
            owned = [s for s in scoped["sessions"] if s["name"] == self.name]
            assert len(owned) <= 1
            if owned:
                self.instance = owned[0]["instance_id"]
        if self.client and self.instance:
            sessions = self.client.call("nession_agent_list_sessions",{"agent_id":self.agent})["sessions"]
            if any(s.get("instance_id") == self.instance and s["name"] == self.name for s in sessions):
                self.client.call("nession_agent_kill_session",{"agent_id":self.agent,"name":self.name,"expected_instance_id":self.instance})
        if self.client and self.profile:
            poll(lambda:self.client.call("nession_server_env_delete",{"name":self.name+".env","source":"server","force":True}))
            self.profile = False
        if self.project:
            self.project_request(self.project)
            self.project = None

    def cleanup_scratch(self):
        if self.pods and not self.scratch_cleaned:
            if self.git_order and not getattr(self, "exclusive_root", False):
                return
            self.live()
            self.execute(["python3","-c",CLEANUP_SCRIPT,self.root],timeout=30)
            self.scratch_cleaned = True

    def stop(self):
        try:
            if not self.finished:
                self.cleanup()
                self.cleanup_scratch()
        finally:
            if self.fixture:
                self.fixture.terminate()
            if self.forward:
                self.forward.terminate()


def serve(lease):
    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass
        def do_POST(self):
            try:
                assert time.monotonic() < lease.deadline
                assert hmac.compare_digest(self.headers.get("Authorization", ""), "Bearer " + lease.ticket)
                size = int(self.headers["Content-Length"])
                assert 0 < size < 16384
                body = json.loads(self.rfile.read(size))
                routes = {"/begin":lease.begin,"/call":lease.call,"/finish":lease.finish,"/git-order":lease.check_git_order}
                data = json.dumps(routes[self.path](body)).encode()
                self.send_response(200)
                self.send_header("Content-Type","application/json")
                self.send_header("Content-Length",str(len(data)))
                self.end_headers()
                self.wfile.write(data)
            except Exception as error:
                print("Broker request refused (" + type(error).__name__ + ")", file=sys.stderr, flush=True)
                self.send_error(403)
    with http.server.HTTPServer(("127.0.0.1",0), Handler) as server:
        server.timeout = 1
        print("Broker ready, port",server.server_port,flush=True)
        while not lease.finished and time.monotonic() < lease.deadline:
            server.handle_request()
        assert lease.finished


def self_test():
    from copy import deepcopy
    compile(CLEANUP_SCRIPT,"owned-cleanup","exec")
    model_ns = {}
    exec(compile(pathlib.Path(__file__).with_name("issue-session-model.py").read_text(),"issue-session-model.py","exec"), model_ns)
    is_aux = model_ns["is_auxiliary_title_request"]
    assert not is_aux({"tools":[{"type":"function"}],"client_metadata":{"x-codex-turn-metadata":json.dumps({"thread_source":"user"})}})
    assert is_aux({"text":{"format":{"type":"json_schema","schema":{"type":"object","properties":{"title":{"type":"string"}}}}}})
    assert is_aux({"client_metadata":{"x-codex-turn-metadata":json.dumps({"thread_source":"thread_title"})}})
    overlay = [{"name":"isolated","type":"dir","sha":"a"*40},{"name":"shared-rwx","type":"dir","sha":"b"*40}]
    verify_overlay_unchanged(overlay, list(reversed(overlay)))
    try:
        verify_overlay_unchanged(overlay, [{"name":"isolated","type":"dir","sha":"c"*40},{"name":"shared-rwx","type":"dir","sha":"b"*40}])
    except AssertionError:
        pass
    else:
        raise AssertionError("mutated staging-01 overlay accepted")
    response = {"jsonrpc":"2.0","id":7,"result":{"ok":True}}
    frames = "event: ping\ndata:\n\ndata: [DONE]\n\ndata: " + json.dumps({**response,"id":6}) + "\n\ndata: " + json.dumps(response) + "\n\n"
    assert rpc_response(frames,7) == response
    assert rpc_response(json.dumps(response),7) == response
    try:
        rpc_response(frames,8)
    except RuntimeError:
        pass
    else:
        raise AssertionError("foreign response settled MCP request")
    receipt = {"environment_id":ENVIRONMENT,"namespace":NAMESPACE,"source_sha":"a"*40,
               "gitops_revision":"b"*40,"issue_deployment":{"issue_number":123,"allocation_id":"c","request_id":"d","workloads":[]}}
    lease = Lease(receipt,123,"SC-04","a"*40)
    slot = {"environment_id":ENVIRONMENT,"state":"allocated","owner_issue":123,"allocation_id":"c",
            "desired":{"source_sha":"a"*40},"desired_request_id":"d"}
    lease.verify_slot({"slots":[slot]})
    def refused(action):
        try:
            action()
        except (AssertionError, ValueError):
            return
        raise AssertionError("unexpected authorized mutation")
    for key,value in [("state","releasing"),("owner_issue",456),("allocation_id","foreign"),
                      ("desired",{"source_sha":"f"*40}),("desired_request_id","new")]:
        changed = deepcopy(slot)
        changed[key] = value
        refused(lambda:lease.verify_slot({"slots":[changed]}))
    foreign = deepcopy(receipt)
    foreign["environment_id"] = "production"
    refused(lambda:Lease(foreign,123,"SC-04","a"*40))
    lease.started = True
    lease.project = "owned"
    lease.agent = "agent"
    lease.live = lambda:None
    class Client:
        def call(self,tool,args):
            if tool == "nession_session_create":
                return {"instance_id":"instance"}
            return {"delivery":"applied"}
    lease.client = Client()
    create = {"agent_id":lease.agent,"name":lease.name,"scope":{"kind":"project","project_id":lease.project},
              "attempt_id":lease.attempt_id,"target":{"kind":"existing","working_dir":lease.workspace},
              "environment":{"mode":"replace","env_files":[{"name":lease.name+".env","source":"server"}]}}
    assert uuid.UUID(lease.attempt_id).version == 4
    for override in [{"attempt_id":str(uuid.uuid4())},{"scope":{"kind":"project","project_id":"foreign"}},
                     {"scope":{"kind":"standalone","reason":"test"}},{"project_id":lease.project}]:
        refused(lambda:lease.call({"name":"nession_session_create","args":{**create,**override}}))
    refused(lambda:lease.call({"name":"nession_server_project_session_create","args":create}))
    assert lease.call({"name":"nession_session_create","args":create})["instance_id"] == lease.instance == "instance"
    refused(lambda:lease.call({"name":"nession_session_create","args":create}))
    bound = {"agent_id":lease.agent,"name":lease.name,"expected_instance_id":lease.instance}
    refused(lambda:lease.call({"name":"nession_agent_session_input","args":{**bound,"actions":[{"type":"text","text":"arbitrary"}]}}))
    refused(lambda:lease.call({"name":"nession_agent_kill_session","args":{**bound,"name":"foreign"}}))
    refused(lambda:lease.call({"name":"nession_server_env_write","args":{"agent_id":lease.agent}}))
    launch = f"HOME={lease.home} CODEX_HOME={lease.home} ../pkg/bin/codex --no-alt-screen"
    assert lease.call({"name":"nession_agent_session_input","args":{**bound,"actions":[{"type":"text","text":launch}]}})["delivery"] == "applied"
    assert lease.operation == 1
    refused(lambda:lease.call({"name":"nession_agent_session_input","args":{**bound,"actions":[{"type":"text","text":lease.prompt}]}}))
    # The Git operation cannot be selected by a terminal lease or by another
    # Issue. A valid attestation for the old slot is still the wrong owner.
    refused(lambda:lease.check_git_order({}))
    wrong = {**receipt, "issue_deployment":{**receipt["issue_deployment"], "issue_number":974}}
    refused(lambda:Lease(wrong,974,"SC-04","a"*40))
    isolated = Lease({**wrong,"environment_id":"staging-02"},974,"SC-04","a"*40)
    assert isolated.git_order and isolated.environment == "staging-02"
    refused(lambda:isolated.check_git_order({}))
    sys.dont_write_bytecode = True
    from git_order_probe import test_barrier
    test_barrier()
    print("Issue Session broker: owner, allocation, source, environment and bounded tools verified")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--issue",type=int,required=True)
    parser.add_argument("--criterion",required=True)
    parser.add_argument("--target",required=True)
    parser.add_argument("--receipt",required=True,help="Immutable Store deployment record path")
    parser.add_argument("--archive",type=pathlib.Path)
    args = parser.parse_args()
    assert args.issue > 0 and re.fullmatch(r"SC-[0-9]{2,}",args.criterion)
    assert re.fullmatch(r"[a-f0-9]{40}",args.target)
    lane = "staging-02" if (args.issue,args.criterion) == (974,"SC-04") else ENVIRONMENT
    assert lane == "staging-02" or args.archive is not None
    assert args.receipt.endswith("/deployment/"+lane+".json")
    assert re.fullmatch(r"runs/\d{4}-\d{2}-\d{2}/\d+-\d+/deployment/staging-0[12]\.json",args.receipt)
    blob = gh("contents/"+args.receipt+"?ref=acceptance-results")
    receipt = json.loads(base64.b64decode(blob["content"]))
    assert blob["path"] == args.receipt and receipt["provenance"]["record_path"] == args.receipt
    lease = Lease(receipt,args.issue,args.criterion,args.target)
    installed = False
    try:
        lease.preparation(args.archive)
        policy = gh("environments/" + SECRET_ENVIRONMENT)
        assert policy["deployment_branch_policy"] == {"protected_branches":False,"custom_branch_policies":True}
        branches = gh("environments/" + SECRET_ENVIRONMENT + "/deployment-branch-policies")
        assert branches["total_count"] == 1 and branches["branch_policies"][0]["name"] == "main" and branches["branch_policies"][0]["type"] == "branch"
        names = json.loads(command(["gh","secret","list","--repo",REPO,"--env",SECRET_ENVIRONMENT,"--json","name"]))
        assert not any(x["name"] == SECRET_NAME for x in names), "concurrent lease exists"
        command(["gh","secret","set",SECRET_NAME,"--repo",REPO,"--env",SECRET_ENVIRONMENT],lease.ticket.encode())
        installed = True
        lease.deadline = time.monotonic() + 900
        serve(lease)
    finally:
        try:
            if installed:
                command(["gh","secret","delete",SECRET_NAME,"--repo",REPO,"--env",SECRET_ENVIRONMENT])
        finally:
            lease.stop()


if __name__ == "__main__":
    try:
        if sys.argv[1:] == ["self-test"]:
            self_test()
        else:
            main()
    except Exception as error:
        print("Issue Session lease failed (" + type(error).__name__ + ")",file=sys.stderr)
        sys.exit(1)
