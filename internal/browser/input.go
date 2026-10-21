package browser

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"regexp"
	"strings"
	"time"
)

// caller text reaches fixed functions only as JSON values.
const inputPointJS = `function() {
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
}`

const inputFillJS = `function(value) {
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
}`

const inputSelectJS = `function(value) {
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
}`

func (r *runtime) inputDone(ctx context.Context, p *page, message string) (string, error) {
	if err := r.ready(ctx, p); err != nil {
		return "", completedError{err}
	}
	return message, nil
}

func (r *runtime) dispatchedInputDone(
	ctx context.Context,
	p *page,
	message string,
) (string, error) {
	if err := r.settle(ctx, p); err != nil {
		return "", completedError{err}
	}
	return message, nil
}

func (r *runtime) click(ctx context.Context, p *page, selector string) (string, error) {
	defer r.release(p)
	document := p.document()
	object, err := r.resolve(ctx, p, selector)
	if err != nil {
		return "", err
	}
	var point struct {
		X float64 `json:"x"`
		Y float64 `json:"y"`
	}
	if err = r.callOn(ctx, p, object, inputPointJS, nil, &point); err != nil {
		return "", err
	}
	if document != p.document() {
		return "", errors.New("document changed before click; take a new snapshot")
	}
	// Chrome holds mouse input for a hidden tab, such as an opener behind
	// its popup, until a 5 s timeout.
	if err = r.call(ctx, p, "Page.bringToFront", nil, nil); err != nil {
		return "", err
	}
	for _, kind := range []string{"mouseMoved", "mousePressed", "mouseReleased"} {
		params := map[string]any{"type": kind, "x": point.X, "y": point.Y}
		if kind != "mouseMoved" {
			params["button"] = "left"
			params["clickCount"] = 1
		}
		if err = r.call(ctx, p, "Input.dispatchMouseEvent", params, nil); err != nil {
			return "", err
		}
	}
	return r.dispatchedInputDone(ctx, p, "Clicked "+selector)
}

func (r *runtime) fill(ctx context.Context, p *page, selector, text string) (string, error) {
	return r.elementInput(ctx, p, selector, text, inputFillJS, "Filled "+selector)
}

func (r *runtime) selectOption(
	ctx context.Context,
	p *page,
	selector, text string,
) (string, error) {
	return r.elementInput(ctx, p, selector, text, inputSelectJS, "Selected option in "+selector)
}

func (r *runtime) elementInput(
	ctx context.Context,
	p *page,
	selector, text, function, message string,
) (string, error) {
	defer r.release(p)
	object, err := r.resolve(ctx, p, selector)
	if err != nil {
		return "", err
	}
	var acknowledged bool
	if err = r.callOn(ctx, p, object, function, []any{text}, &acknowledged); err != nil {
		return "", err
	}
	if !acknowledged {
		return "", errors.New("element did not acknowledge input")
	}
	return r.inputDone(ctx, p, message)
}

func (r *runtime) press(ctx context.Context, p *page, chord string) (string, error) {
	key, err := parseInputKey(chord)
	if err != nil {
		return "", err
	}
	for _, kind := range []string{"keyDown", "keyUp"} {
		params := map[string]any{
			"type":                  kind,
			"key":                   key.Key,
			"code":                  key.Code,
			"windowsVirtualKeyCode": key.Virtual,
			"modifiers":             key.Modifiers,
		}
		if kind == "keyDown" {
			params["text"] = key.Text
		}
		if err = r.call(ctx, p, "Input.dispatchKeyEvent", params, nil); err != nil {
			return "", err
		}
	}
	return r.dispatchedInputDone(ctx, p, "Pressed "+chord)
}

const inputScrollJS = `function(x,y) {
 if (!this.isConnected) throw new Error('element is detached; take a new snapshot');
 this.scrollBy({left:x,top:y,behavior:'instant'});
 return true;
}`

func scrollDelta(request Request) (int, int) {
	amount := request.Amount
	if amount == 0 {
		amount = 600
	}
	switch request.Direction {
	case "up":
		return 0, -amount
	case "left":
		return -amount, 0
	case "right":
		return amount, 0
	default:
		return 0, amount
	}
}

func (r *runtime) scroll(ctx context.Context, p *page, request Request) (string, error) {
	defer r.release(p)
	x, y := scrollDelta(request)
	var acknowledged bool
	var err error
	if request.Selector == "" {
		err = r.evaluate(
			ctx,
			p,
			`function(x,y) { window.scrollBy({left:x,top:y,behavior:'instant'}); return true; }`,
			[]any{x, y},
			&acknowledged,
		)
	} else {
		var object string
		object, err = r.resolve(ctx, p, request.Selector)
		if err == nil {
			err = r.callOn(ctx, p, object, inputScrollJS, []any{x, y}, &acknowledged)
		}
	}
	if err != nil {
		return "", err
	}
	if !acknowledged {
		return "", errors.New("page did not acknowledge scrolling")
	}
	return r.inputDone(ctx, p, "Scrolled "+request.Direction)
}

const inputWaitJS = `function(selector,text) {
 if (selector) return document.querySelector(selector)!==null;
 return (document.body ? document.body.innerText : '').includes(text);
}`

func waitURLPattern(pattern string) (*regexp.Regexp, error) {
	parts := strings.Split(pattern, "*")
	for i := range parts {
		parts[i] = regexp.QuoteMeta(parts[i])
	}
	return regexp.Compile("^" + strings.Join(parts, ".*") + "$")
}

type conditionTimeoutError struct{ error }

func (r *runtime) wait(ctx context.Context, p *page, request Request) (string, error) {
	parent := ctx
	timeout := request.TimeoutMS
	if timeout == 0 {
		timeout = 10000
	}
	ctx, cancel := context.WithTimeout(ctx, time.Duration(timeout)*time.Millisecond)
	defer cancel()
	pattern, err := waitURLPattern(request.URL)
	if err != nil {
		return "", err
	}
	for {
		matched, err := r.waitCondition(ctx, p, request, pattern)
		if err != nil {
			return "", r.waitFailure(parent, err)
		}
		if matched {
			return "Wait condition matched", nil
		}
		if err := waitPoll(ctx); err != nil {
			return "", r.waitFailure(parent, err)
		}
	}
}

func (e conditionTimeoutError) Unwrap() error { return e.error }

func (r *runtime) waitFailure(parent context.Context, err error) error {
	if parent.Err() == nil && errors.Is(err, context.DeadlineExceeded) && r.cdp.err() == nil {
		return conditionTimeoutError{fmt.Errorf("wait condition not met: %w", err)}
	}
	return err
}

func waitPoll(ctx context.Context) error {
	const interval = 50 * time.Millisecond
	deadline, _ := ctx.Deadline()
	// do not start another CDP request at the condition's deadline.
	if time.Until(deadline) <= interval {
		<-ctx.Done()
		return ctx.Err()
	}
	timer := time.NewTimer(interval)
	defer timer.Stop()
	select {
	case <-ctx.Done():
		return ctx.Err()
	case <-timer.C:
		return nil
	}
}

func (r *runtime) waitCondition(
	ctx context.Context,
	p *page,
	request Request,
	pattern *regexp.Regexp,
) (bool, error) {
	if request.URL != "" {
		return pattern.MatchString(p.url()), nil
	}
	text := ""
	if request.Text != nil {
		text = *request.Text
	}
	args, _ := json.Marshal([]string{request.Selector, text})
	expression := "(" + inputWaitJS + ")(..." + string(args) + ")"
	var result jsResult
	if err := r.cdp.evaluateReadOnly(ctx, p.sessionID, expression, &result); err != nil {
		return false, err
	}
	var matched bool
	err := result.decode(&matched)
	return matched, err
}
