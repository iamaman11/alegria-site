import assert from "node:assert/strict";
import { readlink, mkdtemp, mkdir, writeFile, readFile, readdir, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, dirname } from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
const root = await mkdtemp(join(tmpdir(),"alegria-astro-"));
const builder = fileURLToPath(new URL("../build.mjs", import.meta.url));
try {
  const png = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jR1sAAAAASUVORK5CYII=","base64");
  const hash = "b".repeat(64);
  const storage_key = "private-fixture/photo";
  const relativePath = "_alegria/media/" + hash + ".png";
  const staged = join(root,"stage");
  await mkdir(dirname(join(staged,relativePath)),{recursive:true});
  await writeFile(join(staged,relativePath),png);
  await writeFile(join(staged,"unselected-secret.txt"),"must not copy");
  const scope = {tenant_id:"tenant",site_key:"catalog"};
  const media = {storage_key,content_hash:hash,alt:"Catalog photo",decorative:false,caption:"A photo"};
  const binding = {asset_key:"photo",revision:1,variant:"original",storage_key,content_hash:hash,font:null};
  const link = {kind:"page",page_key:"details"};
  const text = value => ({kind:"text",text:value});
  const blocks = [
    {kind:"heading",level:2,text:"Heading"},
    {kind:"text",runs:[text("<script>not executable</script>"),{kind:"link",text:"Details",target:link}]},
    {kind:"list",ordered:true,items:[[text("List item")]]},
    {kind:"table",columns:[{label:"Size",unit:"cm"}],rows:[["42"]]},
    {kind:"media",media},
    {kind:"cards",cards:[{title:"Details",description:"Description",target:link,media}]},
    {kind:"faq",items:[{question:"Question </script>?",answer:[text("Answer "),{kind:"strong",text:"<script> & details"}]}]},
    {kind:"quote",text:"Quote",source:{}},
    {kind:"chart",categories:["A"],series:[{label:"Value",unit:"EUR",decimal_places:2,values:[12345]}]},
    {kind:"call_to_action",label:"Open details",target:link},
  ].map((body,index)=>({key:"block-"+index,body,evidence:[]}));
  const style = {typography:"body",padding:"space",gap:"space",radius:"none",width:"full",alignment:"start"};
  const design = {
    colors:{ink:{red:0,green:0,blue:0},paper:{red:255,green:255,blue:255}},
    fonts:{body:{kind:"system",family:"sans_serif"}}, spacing_px:{space:16},radius_px:{none:0},
    typography:{body:{font:"body",size_px:16,weight:400,line_height_percent:150,foreground:"ink",background:"paper"}},
    grid:[{min_width_px:0,columns:1,max_content_width_px:720,gutter:"space",gap:"space"},
      {min_width_px:960,columns:3,max_content_width_px:1200,gutter:"space",gap:"space"}],
    components:Object.fromEntries(blocks.map(block=>[block.body.kind,style])),
    templates:{default:{body_typography:"body",header:true,navigation:true,footer:true,components:{}}},
    default_template:"default",
  };
  const page = (key,path,contentBlocks,bindings) => ({
    url_path:path,locale:"en",template:null,revision:{page:{...scope,page_key:key},revision_id:"revision-"+key,
      content:{title:key,meta_description:"Description",blocks:contentBlocks}},media_bindings:bindings,
  });
  const snapshot = {design:{scope,summary:{revision:1},design},design_media:[],route_plans:[],published_route_plans:[],
    pages:[page("home","/",blocks,[binding]),page("details","/details/",[],[])],
    media:[{asset:{draft:{site:scope,asset_key:"photo"},revision:1,variants:{},
      original:{manifest:{storage_key,inspection:{content_hash:hash,format:"png",byte_length:png.length,dimensions:{width:1,height:1}}}}}}]};
  const input = join(root,"snapshot.json");
  const run = async (name, value, succeed=true, origin=undefined) => {
    const output=join(root,name);
    await writeFile(input,JSON.stringify(value));
    const env={...process.env,ALEGRIA_ASTRO_SNAPSHOT:input,ALEGRIA_ASTRO_OUTPUT:output,ALEGRIA_ASTRO_STAGED_ASSETS:staged,ASTRO_TELEMETRY_DISABLED:"1"};
    delete env.ALEGRIA_ASTRO_RELEASE_ORIGIN;
    if (origin !== undefined) env.ALEGRIA_ASTRO_RELEASE_ORIGIN=origin;
    const child=spawnSync(process.execPath,[builder],{stdio:"pipe",encoding:"utf8",env});
    if (succeed) assert.equal(child.status,0,child.stdout+"\n"+child.stderr);
    else assert.notEqual(child.status,0,"invalid build unexpectedly succeeded");
    return output;
  };
  const output=await run("first",snapshot);
  const html=await readFile(join(output,"index.html"),"utf8");
  for (const block of blocks) assert.ok(html.includes('data-kind="'+block.body.kind+'"'),block.body.kind);
  assert.ok(html.includes("123.45"));
  assert.ok(html.includes('href="/details/"'));
  assert.ok(html.includes('alt="Catalog photo"'));
  assert.ok(html.includes("font-size:16px"));
  assert.ok(html.includes("min-width:960px"));
  assert.ok(html.includes("noindex,nofollow"));
  assert.ok(!html.includes('type="application/ld+json"'));
  const previewDetails=await readFile(join(output,"details/index.html"),"utf8");
  assert.ok(previewDetails.includes('aria-label="Breadcrumb"'));
  for (const page of [html, previewDetails]) {
    assert.match(page, /<header>\s*<a href="\/">home<\/a>\s*<\/header>/);
    assert.ok(!page.includes("<span>catalog</span>"));
  }
  assert.ok(previewDetails.includes('href="/"' ));
  assert.ok(!html.includes("<script>not executable</script>"));
  assert.ok(!html.includes(storage_key));
  assert.deepEqual(await readFile(join(output,relativePath)),png);
  assert.ok(!(await readdir(output)).includes("unselected-secret.txt"));
  assert.ok((await readFile(join(output,"details/index.html"),"utf8")).includes("revision-details"));
  assert.ok((await readFile(join(output,"robots.txt"),"utf8")).includes("Disallow: /"));
  const changed=structuredClone(snapshot);
  changed.design.summary.revision=2;
  changed.design.design.typography.body.size_px=21;
  changed.design.design.spacing_px.space=24;
  const next=await run("changed",changed);
  const nextHtml=await readFile(join(next,"index.html"),"utf8");
  assert.ok(nextHtml.includes("font-size:21px"));
  assert.ok(nextHtml.includes("padding:24px"));
  assert.ok(nextHtml.includes('data-design-revision="2"'));
  assert.notEqual(html,nextHtml);
  const missing=structuredClone(snapshot);
  missing.pages.pop();
  await run("missing-link",missing,false);
  const foreign=structuredClone(snapshot);
  foreign.media[0].asset.draft.site.site_key="foreign";
  await run("foreign",foreign,false);
  const foreignPage=structuredClone(snapshot);
  foreignPage.pages[1].revision.page.site_key="other-site";
  await run("foreign-page",foreignPage,false);
  console.log("CI_ASTRO_PRIVATE_BUILD=PASS all_blocks responsive_design binary_media links escaped_text no_public_delivery");
  const origin="https://alegria-seo-staging.alegria-site.workers.dev";
  const release=await run("release-candidate",snapshot,true,origin);
  const releaseHome=await readFile(join(release,"index.html"),"utf8");
  const releaseDetails=await readFile(join(release,"details/index.html"),"utf8");
  assert.ok(releaseHome.includes('rel="canonical" href="'+origin+'/"'));
  assert.ok(releaseDetails.includes('rel="canonical" href="'+origin+'/details"'));
  for (const rendered of [releaseHome,releaseDetails]) {
    assert.ok(!rendered.includes("noindex,nofollow"));
    assert.ok(!rendered.includes("data-revision="));
    assert.ok(!rendered.includes("data-site="));
    assert.match(rendered, /<header>\s*<a href="\/">home<\/a>\s*<\/header>/);
    assert.match(rendered, /<footer>\s*<a href="\/">home<\/a>\s*<\/footer>/);
    assert.ok(!rendered.includes("<span>catalog</span>"));
    assert.ok(!rendered.includes("data-design-revision="));
  }
  for (const block of blocks) assert.ok(releaseHome.includes('data-kind="'+block.body.kind+'"'),block.body.kind);
  assert.ok(releaseHome.includes('href="/details"'));
  assert.ok(!releaseHome.includes('href="/details/"'));
  assert.ok(releaseHome.includes("font-size:16px"));
  const structured = rendered => {
    const scripts = [...rendered.matchAll(/<script type="application\/ld\+json">([\s\S]*?)<\/script>/g)];
    assert.equal(scripts.length,1,"one exact JSON-LD script");
    assert.ok(!/[<>&]/.test(scripts[0][1]),"script delimiters must be escaped");
    return JSON.parse(scripts[0][1])["@graph"];
  };
  const homeGraph=structured(releaseHome);
  assert.deepEqual(homeGraph.find(item=>item["@type"]==="WebPage"),{
    "@type":"WebPage",name:"home",url:origin+"/",inLanguage:"en",description:"Description"
  });
  const faq=homeGraph.find(item=>item["@type"]==="FAQPage");
  assert.deepEqual(faq.mainEntity,[{
    "@type":"Question",name:"Question </script>?",
    acceptedAnswer:{"@type":"Answer",text:"Answer <script> & details"}
  }]);
  assert.ok(!homeGraph.some(item=>item["@type"]==="BreadcrumbList"));
  const detailsGraph=structured(releaseDetails);
  const trail=detailsGraph.find(item=>item["@type"]==="BreadcrumbList");
  assert.deepEqual(trail.itemListElement,[
    {"@type":"ListItem",position:1,name:"home",item:origin+"/"},
    {"@type":"ListItem",position:2,name:"details",item:origin+"/details"},
  ]);
  assert.ok(releaseDetails.includes('aria-label="Breadcrumb"'));
  assert.ok(!detailsGraph.some(item=>item["@type"]==="FAQPage"));
  console.log("CI_ASTRO_STRUCTURED_DATA=PASS visible_typed_faq canonical_breadcrumb script_safe private_no_schema");
  assert.deepEqual(await readFile(join(release,relativePath)),png);
  assert.equal(await readFile(join(release,"robots.txt"),"utf8"),
    "User-agent: *\nAllow: /\nSitemap: "+origin+"/sitemap.xml\n");
  assert.equal(await readFile(join(release,"sitemap.xml"),"utf8"),
    '<?xml version="1.0" encoding="UTF-8"?>\n'+
    '<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n'+
    '  <url><loc>'+origin+'/</loc></url>\n'+
    '  <url><loc>'+origin+'/details</loc></url>\n</urlset>\n');
  const files=await readdir(release);
  assert.ok(files.includes("_alegria-private-preview"));
  assert.ok(!files.includes(".alegria_static_site"));
  assert.ok(!files.includes("alegria-static-manifest.json"));
  assert.ok(!(await readdir(output)).includes("sitemap.xml"));
  for (const [index,invalid] of ["http://localhost","https://example.com","https://site.test/path","https://user@site.test",""].entries()) {
    await run("invalid-origin-"+index,snapshot,false,invalid);
  }
  // Stable page identity, changed path: every generated authored link and
  // navigation target must follow it, without an old HTML or sitemap entry.
  const moved=structuredClone(snapshot);
  moved.pages[1].url_path="/guide/";
  const movedOutput=await run("moved-route",moved,true,origin);
  const movedHome=await readFile(join(movedOutput,"index.html"),"utf8");
  const movedPage=await readFile(join(movedOutput,"guide/index.html"),"utf8");
  const movedSitemap=await readFile(join(movedOutput,"sitemap.xml"),"utf8");
  assert.ok(movedHome.includes('href="/guide"'));
  assert.ok(!movedHome.includes('href="/details'));
  assert.ok(movedPage.includes('rel="canonical" href="'+origin+'/guide"'));
  assert.equal(structured(movedPage).find(item=>item["@type"]==="BreadcrumbList").itemListElement.at(-1).item,origin+"/guide");
  assert.ok(movedSitemap.includes("<loc>"+origin+"/guide</loc>"));
  assert.ok(!movedSitemap.includes(origin+"/details"));
  assert.ok(!(await readdir(movedOutput)).includes("details"));

  // Removing a page must not silently discard authored links. The editor
  // supplies the corrected content, then the same renderer removes it from
  // navigation, sitemap and static output. HTTP 410 is a separate proof.
  const retired=structuredClone(moved);
  retired.pages.pop();
  await run("retired-with-links",retired,false,origin);
  retired.pages[0].revision.content.blocks=retired.pages[0].revision.content.blocks
    .filter(block=>!["text","cards","call_to_action"].includes(block.body.kind));
  const retiredOutput=await run("retired-route",retired,true,origin);
  const retiredHome=await readFile(join(retiredOutput,"index.html"),"utf8");
  const retiredSitemap=await readFile(join(retiredOutput,"sitemap.xml"),"utf8");
  assert.ok(!retiredHome.includes('href="/guide'));
  assert.ok(!retiredSitemap.includes(origin+"/guide"));
  assert.ok(!(await readdir(retiredOutput)).includes("guide"));
  // A large site must not repeat all product links in every header.
  const large = structuredClone(snapshot);
  large.pages = [page("home","/",[],[]),page("parts","/parts/",[],[]),
    page("other","/other/",[],[]),page("one","/other/one/",[],[]),
    ...Array.from({length:40},(_,i)=>page("p"+i,"/parts/p"+i+"/",[],[]))];
  const catalog=await run("catalog",large,true,origin);
  const readRoute=path=>readFile(join(catalog,path,"index.html"),"utf8");
  const part=await readRoute("parts/p1");
  assert.ok(!part.includes('href="/parts/p2"'));
  assert.ok(!part.includes('href="/other/one"'));
  assert.ok(part.includes('href="/parts"'));
  const directory=await readRoute("parts");
  for (let i=0;i<40;i++) assert.ok(directory.includes('href="/parts/p'+i+'"'));
  const catalogHome=await readRoute("");
  assert.ok(catalogHome.includes('href="/parts"') && catalogHome.includes('href="/other"'));
  assert.ok(!catalogHome.includes('href="/parts/p1"'));
  const catalogMap=await readFile(join(catalog,"sitemap.xml"),"utf8");
  assert.equal(catalogMap.match(/<loc>/g).length,large.pages.length);
  const state = join(root, "generations");
  const current = join(state, "current");
  const publish = async (value, succeeds=true) => {
    await writeFile(input, JSON.stringify(value));
    const env = {...process.env,ALEGRIA_ASTRO_SNAPSHOT:input,ALEGRIA_ASTRO_STAGED_ASSETS:staged,
      ALEGRIA_ASTRO_INCREMENTAL_STATE:state,ALEGRIA_ASTRO_RELEASE_ORIGIN:origin};
    delete env.ALEGRIA_ASTRO_OUTPUT;
    const child = spawnSync(process.execPath,[builder],{encoding:"utf8",env});
    if (!succeeds) return assert.notEqual(child.status,0);
    assert.equal(child.status,0,child.stdout + child.stderr);
    return JSON.parse(child.stdout.trim().split("\n").at(-1));
  };
  assert.equal((await publish(snapshot)).rendered,2);
  assert.equal((await publish(snapshot)).rendered,0);
  const edit = structuredClone(snapshot);
  edit.pages[1].revision.content.meta_description = "Changed";
  assert.equal((await publish(edit)).reused,1);
  const clean = await run("clean",edit,true,origin);
  for (const file of ["index.html","details/index.html","robots.txt","sitemap.xml",relativePath]) {
    assert.deepEqual(await readFile(join(current,file)),await readFile(join(clean,file)));
  }
  edit.pages[1].revision.content.title = "Renamed";
  assert.equal((await publish(edit)).rendered,2);
  assert.ok((await readFile(join(current,"index.html"),"utf8")).includes("Renamed"));
  assert.equal((await publish(moved)).removed,1);
  assert.ok(!(await readdir(current)).includes("details"));
  const before = await readlink(current);
  await publish({...moved,pages:moved.pages.slice(0,1)},false);
  assert.equal(await readlink(current),before);
  await writeFile(join(current,"index.html"),"corrupt");
  await publish(moved,false);
  assert.equal(await readlink(current),before);
  assert.equal((await publish(retired)).removed,1);
  console.log("CI_ASTRO_INCREMENTAL=PASS reuse clean_parity nav move remove corruption failure_atomicity");
  console.log("CI_ASTRO_ROUTE_RENDER=PASS moved_stable_page canonical_links navigation sitemap removed_html dangling_links_denied no_http_effect");
  console.log("CI_ASTRO_RELEASE_BYTES=PASS same_templates exact_media canonical sitemap robots private_staging invalid_origin_denied");
} finally {
  await rm(root,{recursive:true,force:true});
}
