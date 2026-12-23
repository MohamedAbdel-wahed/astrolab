import '@fontsource/ibm-plex-sans/latin-400.css';
import '@fontsource/ibm-plex-sans/latin-600.css';
import '../css/app.css';
import { createInertiaApp } from '@inertiajs/react';
import { createRoot } from 'react-dom/client';
import Dashboard from './Pages/Dashboard';

createInertiaApp({
    resolve: () => Dashboard,
    setup({ el, App, props }) {
        createRoot(el).render(<App {...props} />);
    },
});
