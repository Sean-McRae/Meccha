// Says when a script of the page asks for something that is the person's to
// give, and what a notification of its says; the page gets the same answer
// as ever. This one stands among the page's own scripts, as only they can be
// heard asking, and hands on what it hears under a name they do not know.
((secret) => {
  const own = Reflect.apply, tell = EventTarget.prototype.dispatchEvent, Said = CustomEvent, json = JSON.stringify;
  const say = (...all) => { try { own(tell, window, [new Said(secret, { detail: json(all) })]); } catch (_) {} };
  const heard = (from, name, says) => {
    const is = from && Object.getOwnPropertyDescriptor(from, name);
    if (!is || typeof is.value !== 'function' || !is.configurable) return null;
    const tells = (args) => { try { says(args); } catch (_) {} };
    const value = new Proxy(is.value, {
      apply: (f, self, args) => { tells(args); return own(f, self, args); },
      construct: (f, args, as) => { tells(args); return Reflect.construct(f, args, as); },
    });
    Object.defineProperty(from, name, { ...is, value });
    return value;
  };
  const of = (name) => globalThis[name] && globalThis[name].prototype;
  const asks = (from, name, what, names) => heard(from, name, () => say(what, names));
  heard(of('MediaDevices'), 'getUserMedia', ([c]) => {
    const all = [c && c.video && 'camera', c && c.audio && 'microphone'].filter(Boolean);
    say('the ' + all.join(' and the '), all);
  });
  asks(of('MediaDevices'), 'getDisplayMedia', 'a picture of the screen', []);
  asks(of('Geolocation'), 'getCurrentPosition', 'the place this computer is at', ['geolocation']);
  asks(of('Geolocation'), 'watchPosition', 'the place this computer is at', ['geolocation']);
  asks(of('Clipboard'), 'readText', 'what is in the clipboard', ['clipboard-read']);
  asks(of('Clipboard'), 'read', 'what is in the clipboard', ['clipboard-read']);
  for (const [from, name] of [['Bluetooth', 'requestDevice'], ['USB', 'requestDevice'], ['HID', 'requestDevice'], ['Serial', 'requestPort']]) asks(of(from), name, 'a device (' + from + ')', []);
  asks(globalThis.Notification, 'requestPermission', 'leave to show notifications', ['notifications']);
  const notice = ([title, more]) => say('', [], title + (more && more.body ? ': ' + more.body : ''));
  heard(of('ServiceWorkerRegistration'), 'showNotification', notice);
  const Notice = heard(globalThis, 'Notification', notice);
  if (Notice) Notice.prototype.constructor = Notice;
})
