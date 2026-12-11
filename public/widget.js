// Starts InPost Pay's Widget 2.0 once its placeholder is on the page. The cart page renders the
// placeholder from a Vue template, so it may appear after this script runs.
(() => {
    const element = document.getElementById('inpost-pay-settings');
    if (!element) return;
    const settings = JSON.parse(element.textContent);
    let started = false;
    const observer = new MutationObserver(start);

    function xsrfToken() {
        const cookie = document.cookie.split('; ').find((value) => value.startsWith('XSRF-TOKEN='));
        return cookie ? decodeURIComponent(cookie.slice('XSRF-TOKEN='.length)) : '';
    }

    async function bindingKey(existing) {
        const response = await fetch(settings.keyUrl, {
            method: 'POST',
            credentials: 'same-origin',
            headers: {
                'Accept': 'application/json',
                'Content-Type': 'application/json',
                'X-Requested-With': 'XMLHttpRequest',
                'X-XSRF-TOKEN': xsrfToken(),
            },
            body: JSON.stringify({ existing }),
        });
        const data = await response.json().catch(() => ({}));
        if (data.redirect) {
            window.location.assign(data.redirect);
            return undefined;
        }
        if (!response.ok) {
            if (existing) return undefined;
            throw new Error('InPost Pay could not bind the cart.');
        }
        return data.key || undefined;
    }

    function start() {
        if (started || !window.InPostPayWidget) return;
        const placeholder = settings.thankYou ? 'inpost-thank-you' : 'inpost-izi-button';
        if (!document.querySelector(placeholder)) return;
        started = true;
        observer.disconnect();

        window.InPostPayWidget.init(settings.thankYou ? {
            merchantClientId: settings.merchantClientId,
            apiBaseUrl: settings.apiBaseUrl,
            language: settings.language,
            basketBindingApiKey: undefined,
        } : {
            merchantClientId: settings.merchantClientId,
            apiBaseUrl: settings.apiBaseUrl,
            language: settings.language,
            basketBindingApiKey: bindingKey(true),
            unboundWidgetClicked: () => bindingKey(false),
            handleBasketEvent(event) {
                if (event === 'orderCreated') {
                    window.location.assign(settings.finishUrl);
                    return true;
                }
                return false;
            },
        });
    }

    observer.observe(document.documentElement, { childList: true, subtree: true });
    window.addEventListener('load', start);
    start();
})();
