import { Deferred, router, usePage } from '@inertiajs/react';
import Endpoints from '../panels/Endpoints';
import Funnel from '../panels/Funnel';
import Retention from '../panels/Retention';
import Revenue from '../panels/Revenue';

/** A panel is loading until its deferred prop arrives, then `ok`, `empty` or `error`. */
function Panel({ name, title, note, empty, className = '', Body }) {
    return (
        <section className={`panel ${className}`} aria-labelledby={`${name}-title`}>
            <h2 id={`${name}-title`}>{title}</h2>
            <p className="note">{note}</p>
            <Deferred
                data={name}
                fallback={
                    <div className="skeleton" role="status">
                        <span className="visually-hidden">Loading {title}</span>
                    </div>
                }
            >
                <PanelState name={name} empty={empty} Body={Body} />
            </Deferred>
        </section>
    );
}

function PanelState({ name, empty, Body }) {
    const data = usePage().props[name];
    if (data.status === 'empty') {
        return <p className="empty">{empty}</p>;
    }
    if (data.status === 'error') {
        return (
            <div className="error" role="alert">
                <p className="error-title">
                    <span aria-hidden="true">!</span>
                    {data.error.title}
                </p>
                <p>{data.error.hint}</p>
                <p>
                    Error code <code>{data.error.code}</code>
                </p>
                {data.error.code !== 'first_seen_unavailable' && (
                    <button type="button" onClick={() => router.reload({ only: [name] })}>
                        Try again
                    </button>
                )}
            </div>
        );
    }
    return <Body {...data} />;
}

export default function Dashboard() {
    return (
        <main>
            <header>
                <h1>Astrolab demo shop</h1>
                <p>Made-up orders and server logs, counted by the Astrolab engine.</p>
            </header>
            <Panel
                name="revenue"
                title="Revenue, last 30 days"
                note="Paid orders, by day in Cairo time."
                empty="No paid orders in this period. Run php artisan demo:seed, then reload."
                className="wide"
                Body={Revenue}
            />
            <Panel
                name="funnel"
                title="Checkout funnel"
                note="Customers reaching each step within a day of viewing a product, last 30 days."
                empty="Nobody entered the funnel in this period. Run php artisan demo:seed, then reload."
                Body={Funnel}
            />
            <Panel
                name="retention"
                title="Weekly retention"
                note="New customers who paid again, by the week they signed up."
                empty="No sign-ups in this period. Run php artisan demo:seed, then reload."
                Body={Retention}
            />
            <Panel
                name="endpoints"
                title="Slowest endpoints"
                note="95% of requests finish faster than this, last 30 days."
                empty="No requests in this period. Run php artisan demo:nginx, then reload."
                className="wide"
                Body={Endpoints}
            />
        </main>
    );
}
