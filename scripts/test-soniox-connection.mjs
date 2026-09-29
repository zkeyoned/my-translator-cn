import test from 'node:test';
import assert from 'node:assert/strict';
import { SonioxClient } from '../src/js/soniox.js';
class Socket {
  static OPEN=1;
  static sockets=[];
  constructor() { this.readyState=0; Socket.sockets.push(this); }
  send() {}
  close() { this.readyState=3; this.onclose?.({code:1000}); }
  open() { this.readyState=1; this.onopen?.(); }
}
globalThis.WebSocket=Socket;
test('stopping while connecting closes the pending socket and cannot resurrect capture', () => {
 const c=new SonioxClient(); const states=[]; c.onStatusChange=s=>states.push(s);
 c.connect({apiKey:'test',targetLanguage:'zh'});
 const ws=Socket.sockets.at(-1); c.disconnect();
 assert.equal(ws.readyState,3);
 ws.open();
 assert.equal(c.isConnected,false);
 c.disconnect();
});
test('a stuck handshake times out instead of listening forever', t => {
 t.mock.timers.enable({apis:['setTimeout','setInterval']});
 const c=new SonioxClient(); const errors=[]; c.onError=e=>errors.push(e);
 c.connect({apiKey:'test',targetLanguage:'zh'});
 t.mock.timers.tick(13000);
 assert.ok(errors.some(e=>/超时/.test(e)));
 c.disconnect();
});
test('native socket sends config before PCM and closes a pending open', async () => {
 const {NativeSonioxSocket}=await import('../src/js/soniox-socket.js');
 const calls=[]; let onEvent;
 globalThis.window={__TAURI__:{core:{
  Channel: class {},
  invoke: async (cmd,args)=>{
   calls.push({cmd,args});
   if(cmd==='soniox_socket_open') onEvent=args.onEvent;
  }
 }}};
 try {
  const ws=new NativeSonioxSocket();
  await ws.queue;
  ws.onopen=()=>ws.send('config');
  onEvent.onmessage({type:'open'});
  ws.send(new Uint8Array([1,2]));
  await ws.queue;
  ws.close();
  await new Promise(r=>setImmediate(r));
  assert.deepEqual(calls.map(c=>c.cmd),['soniox_socket_open','soniox_socket_send','soniox_socket_send','soniox_socket_close']);
  assert.equal(calls[1].args.text,'config');
  assert.deepEqual(calls[2].args.pcm,[1,2]);
  const pending=new NativeSonioxSocket();
  pending.close();
  await new Promise(r=>setImmediate(r));
  onEvent.onmessage({type:'open'});
  assert.equal(pending.readyState,3);
 } finally { delete globalThis.window; }
});
