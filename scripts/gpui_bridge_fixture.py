"""Local, isolated bridge fixture for the GPUI folder selection smoke check."""
import json
import socketserver
import struct
import threading


class FolderBridge(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True

    def __init__(self, webview=False):
        super().__init__(("127.0.0.1", 0), FolderHandler)
        self.webview = webview
        self.eval_commands = []
        self.open_commands = []
        self.opened = threading.Event()
        self.window_id = "fixture-oa"
        self.open_error = False
        self.evaluated = threading.Event()
        self.listed = threading.Event()
        self.operations = []
        threading.Thread(target=self.serve_forever, daemon=True).start()

    def discovery(self):
        return {"pid": 1, "port": self.server_address[1], "url": "", "token": "isolated-ui-fixture", "protocol": 3}


class FolderHandler(socketserver.BaseRequestHandler):
    def exact(self, length):
        result = b""
        while len(result) < length:
            part = self.request.recv(length - len(result))
            if not part:
                raise EOFError()
            result += part
        return result

    def send(self, value):
        data = json.dumps(value, ensure_ascii=False).encode("utf-8")
        if len(data) < 126:
            header = bytes([0x81, len(data)])
        elif len(data) < 65536:
            header = bytes([0x81, 126]) + struct.pack("!H", len(data))
        else:
            header = bytes([0x81, 127]) + struct.pack("!Q", len(data))
        self.request.sendall(header + data)

    def handle(self):
        self.request.settimeout(5)
        try:
            headers = b""
            while not headers.endswith(b"\r\n\r\n"):
                headers += self.exact(1)
            assert b"isolated-ui-fixture" in headers
            self.request.sendall(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n")
            self.send({"event": "status", "command_enabled": True})
            first, second = self.exact(2)
            assert first & 15 == 1 and second & 128
            length = second & 127
            if length == 126:
                length = struct.unpack("!H", self.exact(2))[0]
            elif length == 127:
                length = struct.unpack("!Q", self.exact(8))[0]
            mask = self.exact(4)
            payload = self.exact(length)
            command = json.loads(bytes(value ^ mask[i % 4] for i, value in enumerate(payload)))
            op = command["op"]
            self.server.operations.append(op)
            if self.server.webview:
                if op == "webview_list":
                    self.send({"event": "result", "id": command["id"], "status": "ok", "webviews": [
                        {"webview_id": "fixture-oa", "title": "OA 调试样例", "url": "https://fixture.invalid/oa", "ready": True},
                        {"webview_id": "fixture-other", "title": "另一个小程序", "url": "https://fixture.invalid/other", "ready": False}]})
                    self.server.listed.set()
                elif op == "webview_open":
                    self.server.open_commands.append(command)
                    if self.server.open_error:
                        self.send({"event":"error", "id":command["id"], "message":"fixture menu unavailable"})
                    else:
                        reused = self.server.opened.is_set()
                        self.server.window_id = "fixture-oa-opened"
                        self.send({"event":"result", "id":command["id"], "status":"ok", "ready":True,
                                   "webview_id":self.server.window_id, "bot_id":"123456789", "bot_menu":True,
                                   "title":"OA 调试样例", "url":"https://fixture.invalid/oa", "reused":reused})
                    self.server.opened.set()
                elif op == "webview_eval":
                    assert command["webview_id"] == self.server.window_id, "Script targeted the wrong mini app"
                    self.server.eval_commands.append(command)
                    response = {"event": "result", "id": command["id"], "webview_id": command["webview_id"]}
                    if command["script"].startswith("throw"):
                        response.update(status="error", code="script_error", message="fixture expected error", stack="Error: fixture expected error")
                    else:
                        response.update(status="ok", result={"fixture": True, "script": command["script"]})
                    self.send(response)
                    self.server.evaluated.set()
                else:
                    raise AssertionError(f"Unexpected webview operation: {op}")
                return
            assert op == "list_targets", f"Unexpected operation: {op}"
            self.send({"event": "result", "id": command["id"], "status": "ok",
                       "folders": [{"id": "1", "name": "打卡"}, {"id": "2", "name": "查岗"}],
                       "targets": [
                           {"target": "999", "name": "其他机器人", "kind": "private", "bot": True, "folder_ids": ["1"]},
                           {"target": "-123", "name": "打卡测试群", "kind": "group", "folder_ids": ["1"]},
                           {"target": "123456789", "name": "查岗bot", "kind": "private", "bot": True, "folder_ids": ["2"]}]})
            self.server.listed.set()
        except (EOFError, ConnectionError):
            pass
