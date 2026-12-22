import { useState } from 'react';

const compact = new Intl.NumberFormat('en', { notation: 'compact', maximumFractionDigits: 1 });
const dayName = new Intl.DateTimeFormat('en', { day: 'numeric', month: 'short', timeZone: 'UTC' });
const label = (day) => dayName.format(new Date(`${day}T00:00:00Z`));

/** The next round number up, so the axis ends cleanly without wasting half the plot. */
function ceiling(value) {
    const power = 10 ** Math.floor(Math.log10(value || 1));
    return [1, 2, 3, 4, 5, 6, 8, 10].map((n) => n * power).find((n) => n >= value);
}

export default function Revenue({ currency, scale, total, orders, days }) {
    const [picked, setPicked] = useState(null);
    const unit = 10 ** scale;
    const top = ceiling(Math.max(...days.map((d) => d.minor / unit)));
    const shown = days[picked ?? days.length - 1];

    const move = (event) => {
        const step = { ArrowLeft: -1, ArrowRight: 1 }[event.key];
        if (!step) return;
        event.preventDefault();
        setPicked((i) => Math.min(days.length - 1, Math.max(0, (i ?? days.length - 1) + step)));
    };

    return (
        <>
            <p className="hero">
                <span className="hero-unit">{currency}</span> {total.amount}
            </p>
            <p className="hero-sub">from {orders.toLocaleString('en')} paid orders</p>
            <p className="readout" aria-live="polite">
                <strong>
                    {currency} {shown.amount}
                </strong>{' '}
                on {label(shown.day)}, {shown.orders} orders
            </p>
            <div className="chart">
                <div className="axis" aria-hidden="true">
                    <span>{compact.format(top)}</span>
                    <span>{compact.format(top / 2)}</span>
                    <span>0</span>
                </div>
                <div
                    className="columns"
                    tabIndex={0}
                    role="group"
                    aria-label="Daily revenue chart. Use the left and right arrow keys to read each day."
                    onKeyDown={move}
                    onPointerLeave={() => setPicked(null)}
                >
                    {days.map((d, i) => (
                        <div key={d.day} className="slot" onPointerEnter={() => setPicked(i)} onPointerDown={() => setPicked(i)}>
                            <div
                                className={i === picked ? 'column picked' : 'column'}
                                style={{ height: `${(d.minor / unit / top) * 100}%` }}
                            />
                        </div>
                    ))}
                </div>
                <div className="range" aria-hidden="true">
                    <span>{label(days[0].day)}</span>
                    <span>{label(days[days.length - 1].day)}</span>
                </div>
            </div>
            <details>
                <summary>Show daily figures</summary>
                <table>
                    <thead>
                        <tr>
                            <th scope="col">Day</th>
                            <th scope="col">Orders</th>
                            <th scope="col">Revenue ({currency})</th>
                        </tr>
                    </thead>
                    <tbody>
                        {days.map((d) => (
                            <tr key={d.day}>
                                <th scope="row">{label(d.day)}</th>
                                <td>{d.orders}</td>
                                <td>{d.amount}</td>
                            </tr>
                        ))}
                    </tbody>
                </table>
            </details>
        </>
    );
}
