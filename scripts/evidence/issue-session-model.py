import http.server,json,sys,uuid,pathlib,os
prompt,reply,root=sys.argv[1:]
received_count=0
class FixtureModel(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        global received_count
        if self.path != "/v1/responses":
            self.send_error(404)
            return
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        users = [line for line in request.get("input", []) if line.get("role") == "user"]
        if not users or prompt not in json.dumps(users[-1]):
            self.send_error(400, "unexpected fixture prompt")
            return
        received_count += 1
        counter = pathlib.Path(root,"model-counter-next")
        counter.write_text(str(received_count))
        counter.replace(pathlib.Path(root,"model-counter"))
        response_id = "resp_" + uuid.uuid4().hex
        item_id = "msg_" + uuid.uuid4().hex
        item = {"id": item_id, "type": "message", "role": "assistant", "status": "completed",
                "content": [{"type": "output_text", "text": reply, "annotations": []}]}
        events = [
            ("response.created", {"response": {"id": response_id, "object": "response", "status": "in_progress", "output": []}}),
            ("response.output_item.added", {"output_index": 0, "item": {**item, "status": "in_progress", "content": []}}),
            ("response.content_part.added", {"item_id": item_id, "output_index": 0, "content_index": 0,
                                             "part": {"type": "output_text", "text": "", "annotations": []}}),
            ("response.output_text.delta", {"item_id": item_id, "output_index": 0, "content_index": 0, "delta": reply}),
            ("response.output_item.done", {"output_index": 0, "item": item}),
            ("response.completed", {"response": {"id": response_id, "object": "response", "status": "completed",
                                                "output": [], "usage": {"input_tokens": 10, "output_tokens": 5, "total_tokens": 15}}}),
        ]
        payload = "".join(f"event: {kind}\ndata: {json.dumps(dict(fields, type=kind, sequence_number=index))}\n\n"
                          for index, (kind, fields) in enumerate(events)).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)



server=http.server.ThreadingHTTPServer(("127.0.0.1",0),FixtureModel)
pathlib.Path(root,"model-counter").write_text("0")
pathlib.Path(root,"model-ready").write_text(str(server.server_port))
pathlib.Path(root,"model-pid").write_text(str(os.getpid()))
server.serve_forever()
