// Applies the chosen theme before the page is drawn, so it never flashes
// the other one. "system" (the default) follows the computer's setting.
(function () {
  'use strict';
  var media = window.matchMedia('(prefers-color-scheme: dark)');
  function choice() {
    try {
      return localStorage.getItem('paritas.theme') || 'system';
    } catch (e) {
      return 'system';
    }
  }
  function apply() {
    var c = choice();
    var dark = c === 'dark' || (c === 'system' && media.matches);
    document.documentElement.dataset.theme = dark ? 'dark' : 'light';
    document.documentElement.dataset.themeChoice = c;
  }
  apply();
  media.addEventListener('change', apply);
  window.paritasTheme = {
    choice: choice,
    set: function (c) {
      try {
        localStorage.setItem('paritas.theme', c);
      } catch (e) {}
      apply();
    },
  };
})();
