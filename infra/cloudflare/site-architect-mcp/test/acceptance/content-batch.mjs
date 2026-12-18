// Signed MCP acceptance. Use a disposable tenant with the fixture grants.
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { readFile } from "node:fs/promises";
import { connect } from "./mcp.mjs";
import { executeSite } from "./execute-site.mjs";

const { tenant_id, native } = JSON.parse(await readFile(process.argv[2],"utf8"));
const client = await connect(native);
const editor = client.session(), observer = client.session();
const site = { tenant_id, site_key: "cards-" + randomUUID() };
const execute = executeSite.bind(null, editor, observer);
const conflict = "cms.content.revision_conflict";
const denied = "cms.content.admission_denied";
const page = page_key => ({...site,page_key});
const block = text => ({key:"summary",body:{kind:"text",runs:[{kind:"text",text}]},evidence:[]});
const card = (page_key, title, expected_revision_id = null, manual = false, locale = "en") => ({
  change:{page:page(page_key), expected_revision_id, reason:"Refresh catalogue",
    content:{title,meta_description:null,blocks:[block(title)]}},
  context:{locale,manual,brief:"Explain the product",required_answers:["What is included?"],
    unique_fields:["model"],constraints:["No offers"],template_exceptions:[],original:null},
});
const batch = (batch_id,items) => ({...site,batch_id,items});
const save = (id,items,failure) => execute("cms.content.commit",2,batch(id,items),failure);
const read = async (p,revision_id) => (await execute("cms.content.read",1,{page:p,revision_id})).selection;
const planPage = (key,locale) => ({key,locale,market:"GB",topic_key:"products",kind:"article",
  intent:"informational",path:"/"+key+"/",seo_title:key,h1:key,breadcrumb:key,links:[]});

async function thousandCards() {
  // Synthetic catalogue entities keep this test independent of paid providers.
  const entities = Array.from({length:1000},(_,i)=>({key:"model-"+i,title:"Model "+i}));
  const plan={...site,expected_revision:0,upload_id:randomUUID(),part_count:5};
  const upload = action => execute("planning.site_plan.upload",1,{...plan,action});
  const checksums=[];
  for(let i=0;i<5;i++){
    const pages=entities.slice(i*200,(i+1)*200).map(e=>planPage(e.key,"en"));
    checksums.push((await upload({kind:"part",index:i,pages,assignments:[]})).checksum);
  }
  assert.equal((await upload({kind:"commit",checksums,reason:"Catalogue",exceptions:[]})).status,"committed");
  const pages = new Map();
  let snapshot,offset=0;
  do {
    const window=await execute("planning.site_inventory.read",2,{...site,offset,limit:50,snapshot});
    assert.equal(window.total,1000);
    snapshot ??= window.snapshot;
    assert.deepEqual(window.snapshot,snapshot);
    for(const i of window.items) pages.set(i.path.slice(1,-1),i.page_node_key);
    offset=window.next_offset;
  } while(offset!=null);
  assert.equal(pages.size,1000);
  const items=entities.map(e=>card(pages.get(e.key),e.title));
  const manual=await save("manual",items.slice(0,20).map(i=>card(i.change.page.page_key,"Manual",null,true)));
  for(const [index,row] of manual.items.entries()) items[index].change.expected_revision_id=row.revision_id;
  const preview=await save("catalogue",items.slice(20,25));
  for (const [index,row] of preview.items.entries()) {
    assert.equal(row.outcome,"saved");
    assert.equal((await read(page(row.page_key),row.revision_id)).receipt.content.title,entities[index+20].title);
  }
  console.log("PILOT=PASS");
  const parallel=await save("parallel",items.slice(25,28).map(i=>card(i.change.page.page_key,"Editor",null,true)));
  assert.ok(parallel.items.every(i=>i.outcome==="saved"));
  const fresh = client.session();
  await fresh.open();
  const recovered=executeSite.bind(null,fresh,observer);
  const all=[];
  for(let i=0;i<items.length;i+=25) {
    const receipt=await recovered("cms.content.commit",2,batch("catalogue",items.slice(i,i+25)));
    assert.equal(receipt.items.length,25);
    all.push(...receipt.items);
    if(i%250===0) console.log("BATCH",i);
  }
  assert.deepEqual(all.slice(20,25),preview.items);
  assert.equal(new Set(all.map(i=>i.page_key)).size,1000);
  for(const [n,row] of all.entries()){
    assert.equal(row.page_key,items[n].change.page.page_key);
    assert.equal(row.outcome,n<20?"excluded":n>=25 && n<28?"conflict":"saved");
  }
  const audit=await recovered("cms.content.history",2,{page:page(all[20].page_key),limit:10});
  assert.equal(audit.history.entries.length,1);
  assert.equal(audit.origins[all[20].revision_id].batch_id,"catalogue");
  console.log("CATALOGUE=PASS saved=977 excluded=20 conflict=3");
}

try {
  await editor.open();
  await observer.open();
  console.log("SITE",site.site_key);
  await execute("site.project.create",1,{...site,settings:{title:"Catalogue",purpose:"Select a model",
    audience:"Shoppers",visitor_tasks:["Choose a product"],locales:["en","fr"],markets:["GB"]}});
  await execute("site.topic.commit",2,{...site,topic_key:"products",expected_revision:0,
    title:"Products",purpose:"Catalogue"});
  if(process.argv.includes("--thousand")) {
    await thousandCards();
  } else {
    await smallBatch();
  }
} finally {
  await client.close();
}

async function smallBatch() {
  await execute("planning.site_plan.commit",2,{...site,expected_revision:0,reason:"Catalogue",
    plan:{pages:[planPage("one","en"),planPage("two","en"),planPage("three","fr")],assignments:[],exceptions:[]}});
  const inventory = await execute("planning.site_inventory.read",2,{...site,offset:0,limit:10});
  const ids = Object.fromEntries(inventory.items.map(i=>[i.key,i.page_node_key]));
  const first = card(ids.one,"Model 1"), second = card(ids.two,"Handwritten",null,true);
  const created = await save("initial",[first,second]);
  assert.deepEqual(created.items.map(i=>i.outcome),["saved","saved"]);
  const revision_id = created.items[0].revision_id;
  const p = page(ids.one);
  const original = await read(p);
  assert.deepEqual(original.receipt.content,first.change.content);
  const translation = card(ids.three,"Modèle",null,false,"fr");
  translation.context.original = {page_key:ids.one,revision_id};
  translation.context.template_exceptions = ["French title"];
  const fr = await save("translation",[translation]);
  assert.equal(fr.items[0].outcome,"saved");
  const history = await execute("cms.content.history",1,{page:page(ids.three),limit:10});
  assert.ok(!("origin" in history.entries[0]));
  const extended = await execute("cms.content.history",2,{page:page(ids.three),limit:10});
  assert.deepEqual(extended.history,history);
  const origin=extended.origins[history.entries[0].revision_id];
  assert.deepEqual(origin,{batch_id:"translation",context:translation.context});
  console.log("AUTHORING=PASS");
  const req = {page:p,revision_id,reason:"Verify model",comments:["Check size"],assessment_refs:["check-size"]};
  const submitted = await execute("cms.content.request_review",1,req);
  assert.equal(submitted.receipt.status,"review_required");
  assert.equal(submitted.context.authorized_role,"requester");
  const fresh = client.session();
  await fresh.open();
  const reopen = executeSite.bind(null,fresh,observer);
  const reviews = await reopen("cms.content.review_history",1,{page:p,revision_id,limit:10});
  assert.ok(!("context" in reviews.entries[0]));
  const detailed = await reopen("cms.content.review_history",2,{page:p,revision_id,limit:10});
  assert.deepEqual(detailed.history,reviews);
  assert.deepEqual(detailed.contexts[reviews.entries[0].receipt.dispatch_key],submitted.context);
  const decision = {page:p,revision_id,expected_review_number:1,action:"approve",reason:"Checked",
    previous_event:reviews.entries[0].receipt.dispatch_key};
  const { previous_event,...legacy } = decision;
  await execute("cms.content.review",1,legacy,denied);
  await execute("cms.content.review",2,{...decision,previous_event:"0".repeat(64)},conflict);
  const approved = await execute("cms.content.review",2,decision);
  assert.equal(approved.receipt.status,"approved");
  assert.equal(approved.context.authorized_role,"reviewer");
  await execute("cms.content.review",2,decision,conflict);
  const selected = await execute("cms.content.approved",1,{page:p,revision_id});
  assert.equal(selected.revision.revision_id,revision_id);
  console.log("REVIEW=PASS");
  const edit = {context:first.context,change:{page:p,expected_revision_id:revision_id,reason:"New summary",
    edits:[{kind:"replace_block",block:block("New summary")},{kind:"set_title",title:"New title"}]}};
  const items = [edit,card(ids.two,"Auto",created.items[1].revision_id),translation];
  const result = await save("refresh",items);
  assert.deepEqual(result.items.map(i=>i.outcome),["saved","excluded","conflict"]);
  assert.deepEqual(await reopen("cms.content.commit",2,batch("refresh",items)),result);
  await save("refresh",[{...edit,change:{...edit.change,reason:"Altered"}}],conflict);
  assert.equal((await read(page(ids.two))).receipt.content.title,"Handwritten");
  const newer = await read(p);
  assert.equal(newer.status,"draft");
  assert.equal(newer.review_number,0);
  await execute("cms.content.approved",1,{page:p,revision_id},conflict);
  await execute("cms.content.review",2,{...decision,previous_event:approved.receipt.dispatch_key,
    expected_review_number:2,action:"reopen"},conflict);
  const restore = {context:first.context,change:{page:p,expected_revision_id:newer.receipt.revision_id,
    reason:"Restore original summary",edits:[{kind:"replace_block",block:original.receipt.content.blocks[0]}]}};
  const [a,b] = await Promise.all([save("restore-a",[restore]),save("restore-b",[restore])]);
  assert.deepEqual([a,b].map(r=>r.items[0].outcome).sort(),["conflict","saved"]);
  const restored = await read(p);
  assert.equal(restored.receipt.content.title,"New title");
  assert.deepEqual(restored.receipt.content.blocks,first.change.content.blocks);
  assert.equal(restored.receipt.number,3);
  assert.equal((await read(p,revision_id)).status,"approved");
  await save("bad-locale",[card(ids.three,"Wrong")],denied);
  console.log("RESUME_AND_RESTORE=PASS");

  const revisions = await reopen("cms.content.history",2,{page:p,limit:10});
  const snapshot = (selection,metadata) => {
    const revision = selection.receipt;
    const history = metadata.history.entries.find(h=>h.revision_id===revision.revision_id);
    const origin = metadata.origins[revision.revision_id];
    assert.ok(history && origin);
    return {revision,history,origin};
  };
  const from = snapshot(original,revisions);
  const to = snapshot(newer,revisions);
  const frSnapshot = snapshot(await read(page(ids.three)),extended);
  const compare = (from,to) => reopen("cms.content.compare",2,{from,to});
  const diff = await compare(from,to);
  assert.equal(diff.same_page,true);
  assert.equal(diff.title_changed,true);
  assert.equal(diff.changes[0].block_key,"summary");
  assert.equal(diff.changes[0].body_changed,true);
  assert.equal((await compare(from,frSnapshot)).translation_outdated,false);
  const stale = await compare(to,frSnapshot);
  assert.equal(stale.same_page,false);
  assert.equal(stale.translation_outdated,true);
  const ref = snap => ({page_key:snap.revision.page.page_key,revision_id:snap.revision.revision_id});
  const saved = (from,to,error) => reopen("cms.content.compare_saved",1,{...site,from,to},error);
  assert.deepEqual(await saved(ref(to),ref(frSnapshot)),stale);
  await saved(ref(to),{...ref(frSnapshot),page_key:ids.two},denied);
  console.log("COMPARE=PASS");

  // Both revisions fit separately. Their combined bodies exceed the signed command limit.
  const large = card(ids.one,"Large",restored.receipt.revision_id);
  const runs=Array.from({length:50},()=>({kind:"text",text:"Repair and test."}));
  large.change.content.blocks=Array.from({length:100},(_,i)=>({key:"s"+i,body:{kind:"text",runs},evidence:[]}));
  assert.ok(2*Buffer.byteLength(JSON.stringify(large.change.content))>384*1024);
  const left=(await save("large-one",[large])).items[0];
  large.change.expected_revision_id=left.revision_id;
  large.change.content.blocks[99].body.runs=[{kind:"text",text:"Corrected"}];
  const right=(await save("large-two",[large])).items[0];
  assert.equal(left.outcome,"saved");
  assert.equal(right.outcome,"saved");
  const delta=await saved({page_key:ids.one,revision_id:left.revision_id},{page_key:ids.one,revision_id:right.revision_id});
  assert.deepEqual(delta.changes.map(c=>c.block_key),["s99"]);
  assert.equal(delta.changes[0].body_changed,true);
  console.log("LARGE_COMPARE=PASS");
}
