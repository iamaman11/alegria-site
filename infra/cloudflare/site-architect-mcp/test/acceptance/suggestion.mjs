// Signed MCP acceptance. Use a disposable tenant with the fixture grants.
import { execFileSync } from "node:child_process";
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
const planPage = (key,locale) => ({key,locale,market:"GB",topic_key:"products",kind:"article",
  intent:"informational",path:"/"+key+"/",seo_title:key,h1:key,breadcrumb:key,links:[]});
try {
  await editor.open();
  await observer.open();
  console.log("SITE",site.site_key);
  await execute("site.project.create",1,{...site,settings:{title:"Catalogue",purpose:"Select a model",
    audience:"Shoppers",visitor_tasks:["Choose a product"],locales:["en","fr"],markets:["GB"]}});
  await execute("site.topic.commit",2,{...site,topic_key:"products",expected_revision:0,
    title:"Products",purpose:"Catalogue"});
  await execute("planning.site_plan.commit",2,{...site,expected_revision:0,reason:"Catalogue",
    plan:{pages:[planPage("one","en")],assignments:[],exceptions:[]}});
  const inventory = await execute("planning.site_inventory.read",2,{...site,offset:0,limit:10});
  const page = {...site,page_key:inventory.items[0].page_node_key};
  const text = "Warranty lasts five years.";
  const scope={...site,topic_key:"products"};
  const gb={market:"gb",language:"en"},fr={market:"fr",language:"fr"};
  const material={scope,origin:"author_statement",origin_reference:randomUUID(),
    observed_at_utc_seconds:Math.floor(Date.now()/1000),permission:"reproduction_permitted",text};
  const register=edition=>execute("evidence.authored_source.import",2,{edition,request:{kind:"text",material}});
  const {source}=await register(fr);
  const policy=(edition,expected_revision,status)=>execute("evidence.source_policy.commit",2,
    {edition,request:{expected_revision,policy:{scope,source:{kind:"authored",key:source.source_key},
      revision:expected_revision+1,status,reason:"Regional policy",freshness_ttl_days:90,
      authority:{authority_class:"official_publisher",trust_level:4,independence_group_key:"manufacturer"}}}});
  await policy(fr,0,"enabled");
  await policy(fr,1,"enabled");
  const section = {key:"summary",instruction:"Explain the warranty",text,
    context_key:"topic|"+site.site_key+"|products",source_key:source.source_key,
    snapshot_key:source.snapshot_key,section_id:0};
  const input = {authorization_id:randomUUID(),page,locale:"en",model:"fixture-model",
    brief:"Write a product guide",max_output_tokens:512,max_cost_usd_micros:6000,sections:[section]};
  const suggest = (brief,error) => execute("editorial.draft.suggest",1,brief,
    error && "editorial.suggestion."+error);
  // Only the test administrator may approve a disclosure, independently of MCP.
  function approve(brief,allowance=4096) {
    execFileSync(process.argv[3],["-X","-v","ON_ERROR_STOP=1","-v","brief="+JSON.stringify(brief),"-v","allowance="+allowance],{
      input:`INSERT INTO pipeline.editorial_suggestion_grants_v1
        (authorization_id,tenant_id,principal_id,brief,expires_at,max_input_tokens,input_rate,output_rate)
        VALUES (:'brief'::jsonb->>'authorization_id','mcp-fixture','32085907-1ada-4de0-89da-642cb58cbcba',
          :'brief'::jsonb,clock_timestamp()+interval '10 minutes',:'allowance',1000000,2000000);`});
    return brief;
  }
  await suggest(input,"denied");
  approve(input);
  await suggest(input,"denied"); // Only a French import exists.
  await register(gb);
  await suggest(input,"denied"); // No GB policy yet.
  await policy(gb,0,"withdrawn");
  await suggest(input,"denied"); // Higher French revision must never win.
  await policy(gb,1,"enabled");
  await suggest(approve({...input,authorization_id:randomUUID()},1),"budget_exceeded");
  console.log("EDITION_AND_INPUT_CAP=PASS");
  await suggest({...input,brief:"Other disclosure"},"denied");
  await suggest(approve({...input,authorization_id:randomUUID(),max_cost_usd_micros:1}),"budget_exceeded");
  await suggest(approve({...input,authorization_id:randomUUID(),sections:[{...section,text:"Other"}]}),"source_mismatch");
  // The fixture returns "summary". A different requested key invalidates the response
  // after reservation. A fresh request cannot obtain another send permit.
  const rejected = approve({...input,authorization_id:randomUUID(),sections:[{...section,key:"other"}]});
  await suggest(rejected,"invalid_response_or_usage");
  await suggest(rejected,"already_used");
  const doc = await suggest(input);
  assert.deepEqual(doc.page,page);
  assert.equal(doc.cost_usd_micros,140);
  assert.equal(doc.content.title,"Model guide");
  const [ref] = doc.content.blocks[0].evidence;
  assert.equal(ref.source_key,"authored:"+source.source_key);
  assert.equal(ref.snapshot_ref,source.snapshot_key);
  await suggest(input,"already_used");
  const read = async () => (await execute("cms.content.read",1,{page})).selection;
  assert.equal((await read()).kind,"empty");
  const content = {...doc.content,title:"Edited model guide"};
  const result = await execute("cms.content.commit",2,{...site,batch_id:"edited",items:[{
    change:{page,expected_revision_id:null,reason:"Editor approved",content},
    context:{locale:"en",manual:true,brief:input.brief,required_answers:[],unique_fields:[],
      constraints:[],template_exceptions:[],original:null}}]});
  assert.equal(result.items[0].outcome,"saved");
  assert.deepEqual((await read()).receipt.content,content);
  const counts = execFileSync(process.argv[3],["-XAt","-v","ON_ERROR_STOP=1",
    "-v","site="+site.site_key],{encoding:"utf8",input:`SELECT count(*),count(r.authorization_id),count(r.result),sum(actual_cost)
      FROM pipeline.editorial_suggestion_attempts_v1 a
      JOIN pipeline.editorial_suggestion_grants_v1 g USING(authorization_id)
      LEFT JOIN pipeline.editorial_suggestion_receipts_v1 r USING(authorization_id)
      WHERE g.brief#>>'{page,site_key}'=:'site';`});
  assert.equal(counts.trim(),"2|2|1|280");
  console.log("SUGGESTION=PASS");
} finally {
  await client.close();
}
