// Usage: node --experimental-strip-types test/measure-guide.mjs catalog.json baseline/src candidate/src
// Both checkouts need npm ci. Supply absolute source paths. Timings use a loopback service.
import {readFileSync} from 'node:fs';
import {pathToFileURL} from 'node:url';
const [, , catalog, oldSrc, newSrc] = process.argv;
const data = JSON.parse(readFileSync(catalog));
const subject = {subject:'mcp-fixture',issuer:'https://issuer.example',resource:'https://mcp.example/mcp'};
const size = value => Buffer.byteLength(JSON.stringify(value));
const median = values => values.sort((a,b)=>a-b)[Math.floor(values.length/2)];
for (const [label, root] of [['before',oldSrc],['after',newSrc]]) {
  const {invokeNativeCommand} = await import(pathToFileURL(root+'/native.ts'));
  const {browse,catalogIndependentGuide} = await import(pathToFileURL(root+'/operation_views.ts'));
  const runs = [];
  let metrics;
  for (let i=0;i<31;i++) {
    const id=crypto.randomUUID();
    const started=performance.now();
    let reads=0,request_body_bytes=0,response_body_bytes=0;
    const service={async fetch(request){
      reads++;
      request_body_bytes=Buffer.byteLength(await request.text());
      const wire={request_id:id,action:'list_operations',schema_revision:1,status:'available',result:data};
      response_body_bytes=size(wire);
      return Response.json(wire);
    }};
    const reply=catalogIndependentGuide?.(id,'tasks') ?? browse(await invokeNativeCommand(service,subject,'ab'.repeat(32),'list_operations',id,{}),{guide:'tasks'});
    if(reply.status!=='available') throw Error(JSON.stringify(reply));
    if(i>0) runs.push(performance.now()-started);
    const mcp={content:[{type:'text',text:JSON.stringify(reply)}],structuredContent:{schema_revision:1,result:reply},isError:false};
    metrics={reads,request_body_bytes,response_body_bytes,result_bytes:size(reply.result),mcp_tool_result_bytes:size(mcp)};
  }
  console.log(JSON.stringify({label,...metrics,median_loopback_ms:median(runs)}));
}
