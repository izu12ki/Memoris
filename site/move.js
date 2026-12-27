<script>
// 初めて来た人を、前に選んだ言語か、ブラウザの言語のページに移す。英語のページにだけ入る。
(() => {
  // サイトの中から来たなら、英語を選んでいる。
  if (document.referrer.startsWith(new URL('./', location.href).href)) return;
  const known = tag => {
    const [language, ...rest] = tag.toLowerCase().split('-');
    if (language === 'zh') return /^(hant|tw|hk|mo)$/.test(rest.find(p => /^(hans|hant|tw|hk|mo)$/.test(p))) ? 'zh-hant' : 'zh-hans';
    if (language === 'pt') return 'pt-br';
    return ['en', 'ja', 'ko', 'es', 'fr', 'de'].includes(language) ? language : null;
  };
  let saved;
  try { saved = localStorage.getItem('lang'); } catch {}   // 保存を禁じているブラウザでは例外になる。
  const lang = (saved && known(saved)) || navigator.languages.map(known).find(Boolean);
  if (!lang || lang === 'en') return;
  const page = location.pathname.split('/').pop();
  location.replace(`${lang}/${page}${location.search}${location.hash}`);
})();
</script>
