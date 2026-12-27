function(value) {
 if (!this.isConnected) throw new Error('element is detached; take a new snapshot');
 if (this.matches(':disabled') || this.getAttribute('aria-disabled')==='true') throw new Error('element is disabled');
 if (this.readOnly) throw new Error('element is read-only');
 let proto;
 if (this instanceof HTMLTextAreaElement) proto=HTMLTextAreaElement.prototype;
 else if (this instanceof HTMLInputElement && !['button','checkbox','radio','file','submit','reset','image','hidden'].includes(this.type)) proto=HTMLInputElement.prototype;
 else throw new Error('fill requires a text input or textarea');
 this.focus();
 Object.getOwnPropertyDescriptor(proto,'value').set.call(this,value);
 if (this.value!==value) throw new Error('input rejected or sanitized the requested value; inspect the field before continuing');
 this.dispatchEvent(new Event('input',{bubbles:true}));
 this.dispatchEvent(new Event('change',{bubbles:true}));
 return true;
}