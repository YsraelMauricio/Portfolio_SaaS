import TwoFactorForm from '../TwoFactorForm';

type Props = { searchParams: Promise<{ mode?: string }> };

export default async function AdminTwoFactorPage({ searchParams }: Props) {
  const { mode } = await searchParams;
  return <TwoFactorForm initialMode={mode === 'verify' ? 'verify' : 'setup'} />;
}
