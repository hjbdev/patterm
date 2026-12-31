(function () {
  var host = window.parent;
  var state = { answers: {}, canAnswer: false };
  var listeners = [];
  var pending = {};
  var nextRequest = 1;
  var lastHeight = -1;
  function post(message) { message.source = 'patterm-figure'; host.postMessage(message, '*'); }
  function report() {
    var root = document.documentElement;
    var height = Math.ceil(Math.max(root.getBoundingClientRect().height, document.body ? document.body.scrollHeight : 0));
    if (height !== lastHeight) { lastHeight = height; post({ type: 'size', height: height }); }
  }
  var observer = new ResizeObserver(report);
  observer.observe(document.documentElement);
  // An SVG stretched to the frame distorts its text and dots, and pages are
  // wider or narrower than their author assumed, so drawings with text keep
  // their shape and fit instead.
  function unstretch() {
    var drawings = document.getElementsByTagName('svg');
    for (var i = 0; i < drawings.length; i++) {
      var svg = drawings[i];
      if (/^\s*none\s*$/i.test(svg.getAttribute('preserveAspectRatio') || '') && svg.getElementsByTagName('text').length) svg.setAttribute('preserveAspectRatio', 'xMidYMid meet');
    }
  }
  new MutationObserver(unstretch).observe(document.documentElement, { childList: true, subtree: true, attributes: true, attributeFilter: ['preserveAspectRatio'] });
  document.addEventListener('DOMContentLoaded', function () { if (document.body) observer.observe(document.body); unstretch(); report(); });
  addEventListener('load', report);
  // Web links ask Patterm, which shows the address for the user to open;
  // anything else would navigate the frame.
  document.addEventListener('click', function (event) {
    var link = event.target && event.target.closest ? event.target.closest('a[href]') : null;
    if (!link || link.getAttribute('href').charAt(0) === '#') return;
    event.preventDefault();
    if (/^https?:/i.test(link.href)) post({ type: 'open-link', url: link.href });
  }, true);
  addEventListener('message', function (event) {
    if (event.source !== host || !event.data || event.data.source !== 'patterm-host') return;
    var data = event.data;
    if (data.type === 'state') {
      state = { answers: data.answers || {}, canAnswer: Boolean(data.canAnswer) };
      listeners.slice().forEach(function (listener) { try { listener(); } catch (error) { console.error(error); } });
    } else if (data.type === 'answer-result' && pending[data.requestId]) {
      var request = pending[data.requestId];
      delete pending[data.requestId];
      if (data.ok) request.resolve(); else request.reject(new Error(data.error || 'The answer was not sent'));
    }
  });
  window.patterm = Object.freeze({
    answer: function (id, picks) {
      return new Promise(function (resolve, reject) {
        var requestId = nextRequest++;
        pending[requestId] = { resolve: resolve, reject: reject };
        post({ type: 'answer', requestId: requestId, id: String(id), picks: JSON.parse(JSON.stringify(Array.isArray(picks) ? picks : [picks])) });
      });
    },
    answered: function (id) { return state.answers[id] || null; },
    get canAnswer() { return state.canAnswer; },
    onChange: function (listener) { listeners.push(listener); },
    data: __PATTERM_FIGURE_DATA__
  });
})();
