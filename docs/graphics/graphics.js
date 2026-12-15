const theme = new URLSearchParams(location.search).get('theme') === 'd' ? 'd' : 'l';
document.querySelector('.card').classList.add('t-' + theme);
