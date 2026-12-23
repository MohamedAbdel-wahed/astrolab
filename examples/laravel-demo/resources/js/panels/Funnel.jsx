const NAMES = {
    product_viewed: 'Viewed a product',
    added_to_cart: 'Added to cart',
    checkout_started: 'Started checkout',
    order_paid: 'Paid',
};

const percent = (ratio) => (ratio === null ? '' : `${Math.round(ratio * 100)}%`);

export default function Funnel({ steps }) {
    const first = steps[0].identities;

    return (
        <ol className="funnel">
            {steps.map((step, i) => (
                <li key={step.event}>
                    <div className="funnel-line">
                        <span>{NAMES[step.event] ?? step.event}</span>
                        <strong>{step.identities.toLocaleString('en')}</strong>
                    </div>
                    <div className="track">
                        <div className="bar" style={{ width: `${(step.identities / first) * 100}%` }} />
                    </div>
                    <p className="note">
                        {i === 0
                            ? 'Everyone who entered'
                            : `${percent(step.conversion_from_previous)} of the step before, ${percent(step.conversion_from_start)} of all`}
                    </p>
                </li>
            ))}
        </ol>
    );
}
