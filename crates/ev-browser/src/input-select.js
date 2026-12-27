function(value) {
 if (!this.isConnected) throw new Error('element is detached; take a new snapshot');
 if (!(this instanceof HTMLSelectElement)) throw new Error('select requires a select element');
 if (this.matches(':disabled') || this.getAttribute('aria-disabled')==='true') throw new Error('element is disabled');
 const options=Array.from(this.options);
 const option=options.find(o=>o.value===value) || options.find(o=>o.text===value);
 if (!option) throw new Error('no option matches the supplied value or text');
 if (option.disabled || (option.parentElement instanceof HTMLOptGroupElement && option.parentElement.disabled)) throw new Error('option is disabled');
 this.focus();
 for (const o of options) o.selected=o===option;
 this.dispatchEvent(new Event('input',{bubbles:true}));
 this.dispatchEvent(new Event('change',{bubbles:true}));
 return true;
}