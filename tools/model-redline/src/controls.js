const q=s=>document.querySelector(s), all=s=>document.querySelectorAll(s);
function select(id, reveal){
  all('.active').forEach(e=>e.classList.remove('active'));
  all('[data-id="'+id+'"]').forEach(e=>e.classList.add('active'));
  q('article').replaceChildren(q('#d'+id).content.cloneNode(true));
  if(reveal){
    const button=q('aside .active');
    if(button.hidden){q('input').value='';filter()}
    q('aside').scrollTop=button.offsetTop-q('aside').clientHeight/2;
  }
}
function filter(){
  const term=q('input').value.toLowerCase();
  all('aside button').forEach(b=>b.hidden=!b.textContent.toLowerCase().includes(term))
}
q('input').oninput=()=>{
  filter();
  const first=q('aside button:not([hidden])');
  if(first && q('aside .active')?.hidden)select(first.dataset.id,false);
  q('aside').scrollTop=0;
};
q('main').onclick=e=>{
  const hit=e.target.closest('[data-id]');
  if(hit)select(hit.dataset.id,!!hit.closest('svg'));
};
for(const id of ['split','overlay','focus']){
  q('#'+id).onclick=()=>{
    q('#views').className=id;
    all('nav button[id]').forEach(b=>b.setAttribute('aria-pressed',b.id===id));
    q('footer').firstChild.textContent=({split:'Left · before   /   Right · after',overlay:'Dashed · old edges   /   Solid · new surfaces',focus:'After · selected surface in context'})[id]+'   /   XYZ '+q('footer').textContent.split('XYZ ').pop()
  }
}
select(1,false);
