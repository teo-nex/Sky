import assert from "node:assert/strict";
import http from "node:http";
import { once } from "node:events";
import { test } from "node:test";
import { Continuation, createBridge } from "../sky-responses-ws.mjs";

const user = {role:"user",content:"Review"};
const output = {role:"assistant",type:"message",content:[{type:"output_text",text:"OK"}]};
const next = {role:"user",content:"Continue"};
const body = {model:"fixture",tools:[{type:"function",name:"policy"}],input:[user],stream:true,store:false,prompt_cache_key:"session"};
const reply = {id:"r1",status:"completed",output:[output],usage:{input_tokens:1500,input_tokens_details:{cached_tokens:1024}}};

test("continues only an exact completed history with the same model-facing settings",()=>{
  function prepared(changes) {
    const s=new Continuation();
    s.complete(s.prepare(body),reply);
    return s.prepare({...body,input:[user,output,next],...changes});
  }
  assert.deepEqual(prepared({}).frame.input,[next]);
  assert.equal(prepared({}).frame.previous_response_id,"r1");
  for (const changes of [{input:[user,next]},{input:[user]},{tools:[]},{instructions:"new"}]) {
    assert.equal(prepared(changes).reuse,false);
    assert.equal(prepared(changes).frame.previous_response_id,undefined);
  }
  const s=new Continuation();
  s.complete(s.prepare(body),{...reply,status:"failed"});
  assert.equal(s.prepare({...body,input:[user,output,next]}).reuse,false);
});

async function listen(server) {
  server.listen(0,"127.0.0.1");
  await once(server,"listening");
  return "http://127.0.0.1:"+server.address().port+"/v1";
}
async function stop(server) {
  const end=once(server,"close");
  server.close();
  server.closeAllConnections();
  await end;
}

test("carries provider usage intact and isolates simultaneous and differently authenticated callers",async()=>{
  const sockets=[], original=globalThis.WebSocket;
  class Socket extends EventTarget {
    static CLOSING=2;
    constructor(url,options) {
      super();this.headers=options.headers;this.frames=[];this.readyState=0;sockets.push(this);
      queueMicrotask(()=>{this.readyState=1;this.dispatchEvent(new Event("open"));});
    }
    send(text) {
      this.frames.push(JSON.parse(text));
      setTimeout(()=>this.dispatchEvent(new MessageEvent("message",{data:JSON.stringify({type:"response.completed",response:reply})})),25);
    }
    close() {this.readyState=3;this.dispatchEvent(new Event("close"));}
  }
  globalThis.WebSocket=Socket;
  const server=createBridge("http://127.0.0.1:8123/v1","fixture");
  try {
    const url=await listen(server);
    async function send(input,credential="Bearer fixture") {
      const res=await fetch(url+"/responses",{method:"POST",headers:{authorization:credential,"content-type":"application/json"},body:JSON.stringify({...body,input})});
      assert.equal(res.status,200);
      const text=await res.text();
      return JSON.parse(text.split("\n").find(x=>x.startsWith("data:")).slice(5));
    }
    assert.deepEqual((await send([user])).response.usage,reply.usage);
    await send([user,output,next]);
    assert.equal(sockets.length,1);
    assert.deepEqual(sockets[0].frames[1].input,[next]);
    assert.equal(sockets[0].headers.authorization,"Bearer fixture");
    await send([user,output,next],"Bearer other");
    assert.equal(sockets.length,2);
    assert.equal(sockets[1].frames[0].previous_response_id,undefined);
    await Promise.all([send([user]),send([user])]);
    assert.equal(sockets.length,3);
  } finally {await stop(server);globalThis.WebSocket=original;}
});

test("preserves explicit HTTP continuations and requires an authorized local destination",async()=>{
  assert.throws(()=>createBridge("https://example.org/v1","fixture"));
  let forwarded;
  const upstream=http.createServer(async(req,res)=>{
    const parts=[];
    for await(const part of req) parts.push(part);
    forwarded={url:req.url,headers:req.headers,body:JSON.parse(Buffer.concat(parts))};
    res.writeHead(200,{"content-type":"application/json","x-codex-turn-state":"hint"}).end('{"ok":true}');
  });
  const base=await listen(upstream);
  const local=createBridge(base,"fixture");
  try {
    const url=await listen(local), input={...body,previous_response_id:"caller-owned"};
    const send=(headers)=>fetch(url+"/responses",{method:"POST",headers,body:JSON.stringify(input)});
    const denied=await send({"content-type":"application/json"});assert.equal(denied.status,401);await denied.text();
    const res=await send({"content-type":"application/json","authorization":"Bearer own","x-codex-turn-state":"explicit"});
    assert.equal(res.status,200);assert.deepEqual(await res.json(),{ok:true});
    assert.equal(res.headers.get("x-codex-turn-state"),"hint");
    assert.deepEqual(forwarded.body,input);
    assert.equal(forwarded.headers["x-codex-turn-state"],"explicit");
    assert.equal(forwarded.url,"/v1/responses");
  } finally {await stop(local);await stop(upstream);}
});
