function() {
 if (!this.isConnected) throw new Error('element is detached; take a new snapshot');
 if (this.matches(':disabled') || this.getAttribute('aria-disabled') === 'true') throw new Error('element is disabled');
 this.scrollIntoView({block:'center',inline:'center'});
 const r=this.getBoundingClientRect();
 const x=(Math.max(0,r.left)+Math.min(innerWidth,r.right))/2;
 const y=(Math.max(0,r.top)+Math.min(innerHeight,r.bottom))/2;
 if (r.width<=0 || r.height<=0 || x<0 || y<0 || x>=innerWidth || y>=innerHeight) throw new Error('element is not visible');
 const hit=document.elementFromPoint(x,y);
 if (!hit || !(hit===this || this.contains(hit))) throw new Error('element is covered; remove the overlay before clicking');
 return {x,y};
}